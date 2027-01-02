import Foundation
import SwiftData
import DashSDKFFI

/// Read seam for the persistence reads whose failure must reject the round.
///
/// The asset-lock guards withhold outputs a finalized lock has already
/// consumed, so each of them treats an unreadable table as a failure
/// rather than as "nothing to withhold". Those branches only run when a
/// `fetch` throws, which a live store never does on demand, so the reads
/// they protect are taken through a fetcher the handler owns instead of
/// calling the context directly. Production passes `LiveModelFetcher` —
/// `ModelContext.fetch` verbatim.
protocol ModelFetching: Sendable {
    func fetch<T: PersistentModel>(
        _ descriptor: FetchDescriptor<T>,
        in context: ModelContext
    ) throws -> [T]
}

private enum AssetLockPersistenceError: Error {
    case malformedRecord
    case duplicateOperationId
    case conflictingShieldedRecipient
    case conflictingIdentityRecipient
    case conflictingPlatformAddressRecipients
    case assignmentOnConsumedLock
    case recipientsWithoutUpsert
    case missingRecord
    case requiresChangeset

    /// What the identity-recipient and Platform-address-recipient callbacks
    /// return for this refusal. The contract
    /// (`assign_asset_lock_identity_recipient`) classifies a missing row, a
    /// row recording another recipient and a consumed row recording none as
    /// constraint violations; anything else is not a verdict on the data and
    /// stays a plain failure.
    var recipientRC: Int32 {
        switch self {
        case .missingRecord, .conflictingIdentityRecipient, .conflictingPlatformAddressRecipients,
             .assignmentOnConsumedLock:
            return PlatformWalletPersistRC.constraint
        case .malformedRecord, .duplicateOperationId, .conflictingShieldedRecipient,
             .recipientsWithoutUpsert, .requiresChangeset:
            return -1
        }
    }
}

/// Why the transactions stored before they are sent could not be written, or
/// handed back at a load. Every case comes before the round's `save()`.
private enum PendingBroadcastPersistenceError: Error {
    /// The store could not be read. It may be the next time.
    case unreadable
    case requiresChangeset
    case walletMissing
    case networkUnknown
    case malformedTxid

    /// What the callbacks return for it. Both answers say that nothing was
    /// kept, so Rust may tell the user that a payment was not sent and free
    /// its coins. Only a failed `save()` leaves that open, and keeps the plain
    /// failure (`changesetEndCallback`).
    var rc: Int32 {
        switch self {
        case .unreadable:
            return PlatformWalletPersistRC.transient
        case .requiresChangeset, .walletMissing, .networkUnknown, .malformedTxid:
            return PlatformWalletPersistRC.constraint
        }
    }

    /// `-1` for an error of another type: it says nothing about what was kept.
    static func rc(for error: Error) -> Int32 {
        (error as? Self)?.rc ?? -1
    }
}

struct LiveModelFetcher: ModelFetching {
    func fetch<T: PersistentModel>(
        _ descriptor: FetchDescriptor<T>,
        in context: ModelContext
    ) throws -> [T] {
        try context.fetch(descriptor)
    }
}

/// Logs a read that failed, and passes the error on. Rust learns only that
/// the round was refused, and a caller that takes the row for missing says
/// nothing at all.
private struct LoggingModelFetcher: ModelFetching {
    let reads: ModelFetching

    func fetch<T: PersistentModel>(
        _ descriptor: FetchDescriptor<T>,
        in context: ModelContext
    ) throws -> [T] {
        do {
            return try reads.fetch(descriptor, in: context)
        } catch {
            SDKLogger.event(
                "persistence_read_failed",
                category: .persistence,
                severity: .error,
                fields: ["model": .publicText(String(describing: T.self))],
                error: error
            )
            throw error
        }
    }
}

/// Return values by which a persistence callback classifies its own failure.
///
/// The ABI is defined by `PLATFORM_WALLET_PERSIST_RC_*` in
/// `packages/rs-platform-wallet-ffi/src/persistence.rs` and must change only
/// together with it. Named here so no callback ever spells the literal — the
/// same integers mean unrelated things in other native callback families.
public enum PlatformWalletPersistRC {
    /// A retryable failure after which **nothing was applied**. Returning it
    /// from a callback inside a changeset round also asserts that the failed
    /// round was rolled back whole.
    public static let transient: Int32 = -2
    /// A constraint / integrity violation — the data is wrong, not the store.
    public static let constraint: Int32 = -3
}

/// Bridges FFI persistence callbacks to SwiftData storage.
///
/// Allocated as a class so its pointer can be passed as the opaque `context`
/// to the Rust persistence callbacks. Must be retained for the lifetime of
/// the `PlatformWalletManager`.
///
/// Callback return values: `0` succeeds and any non-zero value fails. A
/// plain non-zero failure means "do not retry". A callback that can
/// classify its own failure may instead return
/// `PlatformWalletPersistRC.transient` for a retryable failure
/// after which nothing was applied, or
/// `PlatformWalletPersistRC.constraint` for an integrity
/// violation; Rust forwards the classification to its caller (as
/// `PlatformWalletError.persisterStoreTransient` and friends), and delivers a
/// round refused as transient again before that wallet's next one when the
/// wallet already holds its change. Returning the transient sentinel from
/// a callback inside a changeset round additionally asserts that a failed
/// round is rolled back whole — which this handler does, via
/// `endChangeset(success: false)`, whose C shim then reports the rollback
/// done (`0`). The handlers below return `0` / `1` / `-1`, which read as
/// fatal, except the identity-recipient and Platform-address-recipient
/// callbacks, which return `PlatformWalletPersistRC.constraint` for a
/// refused recipient, and the pending-broadcast callbacks, which classify
/// every failure of their own (`PendingBroadcastPersistenceError`); opting in
/// is a per-callback change.
// All mutable state (`backgroundContext`, caches) is confined to `serialQueue`
// — the handler's de-facto actor — so it is safe to hand to a `@Sendable`
// closure (e.g. the off-main `serialQueue.async` backfill dispatch).
//
// Known coverage deviation: the deferred contact-crypto queue
// (`PlatformWalletChangeSet.pending_contact_crypto_added/_cleared`) has no
// persister vtable slot, so it is NOT durable on this host. After a restart
// Rust queues the account builds missing for the restored contacts again when
// it loads the wallet; every other entry waits for the recurring sweep.
public final class PlatformWalletPersistenceHandler: @unchecked Sendable {
    static func shouldRestoreProviderSpecialTransaction(
        walletId: Data,
        involvedAccounts: [(walletId: Data, accountType: UInt32)]
    ) -> Bool {
        involvedAccounts.contains { account in
            account.walletId == walletId
                && account.accountType >= 8
                && account.accountType <= 11
        }
    }

    /// Wallet a TXO belongs to, resolved the way `loadWalletList` already
    /// resolves it.
    ///
    /// `PersistentTxo.walletId` is a denormalized convenience field and is
    /// **empty on rows written before it existed**. Comparing it raw makes
    /// every legacy TXO look like it belongs to no wallet — which, for
    /// sent-payment reconstruction, silently reclassifies a real spend as
    /// "not ours" and drops the payment. Fall back to the owning account's
    /// wallet for those rows.
    ///
    /// `account.wallet` is non-optional on the model but is a fault-loaded
    /// relationship, so it is read through an Optional cast: a
    /// relationship-store inconsistency would otherwise crash here.
    static func resolvedWalletId(of txo: PersistentTxo) -> Data? {
        if !txo.walletId.isEmpty {
            return txo.walletId
        }
        let account: PersistentAccount? = txo.account
        guard let account else { return nil }
        let wallet: PersistentWallet? = account.wallet
        return wallet?.walletId
    }

    static func walletOwnsTransaction(
        walletId: Data,
        transaction: PersistentTransaction
    ) -> Bool {
        if transaction.involvedAccounts.contains(where: {
            let wallet: PersistentWallet? = $0.wallet
            return wallet?.walletId == walletId
        }) {
            return true
        }
        if transaction.outputs.contains(where: { resolvedWalletId(of: $0) == walletId }) {
            return true
        }
        if transaction.inputs.contains(where: { resolvedWalletId(of: $0) == walletId }) {
            return true
        }
        // `PersistentPendingInput` carries no account relationship, so its
        // denormalized `walletId` is the only thing to compare — it is also a
        // newer row type, written only by the current send path.
        return transaction.pendingInputs.contains(where: { $0.walletId == walletId })
    }

    let modelContainer: ModelContainer

    /// Network this handler's owning `PlatformWalletManager` is bound
    /// to. When set, `loadWalletList` filters out persisted wallets
    /// from other networks so a per-network manager only restores its
    /// own wallets. `nil` keeps the legacy "load every wallet"
    /// behavior for callers that don't yet thread network through —
    /// once the example app's `WalletManagerStore` is the only
    /// caller, the `nil` path can be retired.
    let network: Network?

    /// Background context for writing from callback threads.
    ///
    /// `ModelContext` is not thread-safe — touching it from the
    /// Rust-owned native threads that drive the persistence
    /// callbacks corrupts SwiftData's internal state and crashes
    /// inside `fetch`/`save`. The context is therefore confined to
    /// `serialQueue`: every public entry point wraps its body in
    /// `onQueue { … }`, and internal helpers (`upsertTransaction`,
    /// `markUtxoSpent`, …) assume they are already on the queue.
    private let backgroundContext: ModelContext

    /// Taken instead of `backgroundContext.fetch` by the reads whose
    /// failure must reject the round (see `ModelFetching`).
    private let modelFetcher: ModelFetching

    /// Context dedicated to tracked-masternode whole-set writes. Those writes
    /// are not part of a wallet changeset and must become durable before their
    /// synchronous FFI callback reports success. Keeping them off
    /// `backgroundContext` prevents an unrelated changeset rollback from
    /// discarding a successful track/untrack/rename operation.
    private let trackedMasternodeContext: ModelContext

    /// Serial queue that owns `backgroundContext` and any other
    /// non-Sendable handler state (`loadAllocations`). All public
    /// entry points — both the FFI callback shims and the
    /// app-facing accessors — funnel through `onQueue` so the
    /// context is only ever touched on this queue.
    private let serialQueue = DispatchQueue(
        label: "org.dash.platform-wallet.persistence",
        qos: .userInitiated
    )

    /// True while inside a begin/end changeset bracket. When set,
    /// per-kind helpers skip their own `backgroundContext.save()` and
    /// let `endChangeset` commit (or rollback) the whole round
    /// atomically.
    private var inChangeset = false

    /// Each asset lock's row as stored before the open round first wrote it,
    /// keyed by `outPointHex`. A conflicting recorded recipient is judged
    /// against this status, not the one the same round staged: a consumed
    /// snapshot must not turn a live row's conflict into a stale value it
    /// drops, as the SQLite store checks the row as it was before the update.
    /// A stale conflicting snapshot is skipped whole: the sidecar, which
    /// arrives after the row's upsert, restores these values.
    private var assetLockRowBeforeRound: [String: AssetLockRowBeforeRound] = [:]

    /// The columns an asset-lock upsert writes, as stored before the round.
    private struct AssetLockRowBeforeRound {
        let walletId: Data
        let transactionBytes: Data
        let fundingTypeRaw: Int
        let identityIndexRaw: Int32
        let accountIndexRaw: Int32
        let amountDuffs: Int64
        let statusRaw: Int
        let proofBytes: Data?
        let operationId: Data?
        let shieldedRecipientRaw43: Data?
        let identityRecipient: Data?
        let platformAddressRecipients: Data?
        let updatedAt: Date

        init(_ row: PersistentAssetLock) {
            walletId = row.walletId
            transactionBytes = row.transactionBytes
            fundingTypeRaw = row.fundingTypeRaw
            identityIndexRaw = row.identityIndexRaw
            accountIndexRaw = row.accountIndexRaw
            amountDuffs = row.amountDuffs
            statusRaw = row.statusRaw
            proofBytes = row.proofBytes
            operationId = row.operationId
            shieldedRecipientRaw43 = row.shieldedRecipientRaw43
            identityRecipient = row.identityRecipient
            platformAddressRecipients = row.platformAddressRecipients
            updatedAt = row.updatedAt
        }

        func restore(_ row: PersistentAssetLock) {
            row.walletId = walletId
            row.transactionBytes = transactionBytes
            row.fundingTypeRaw = fundingTypeRaw
            row.identityIndexRaw = identityIndexRaw
            row.accountIndexRaw = accountIndexRaw
            row.amountDuffs = amountDuffs
            row.statusRaw = statusRaw
            row.proofBytes = proofBytes
            row.operationId = operationId
            row.shieldedRecipientRaw43 = shieldedRecipientRaw43
            row.identityRecipient = identityRecipient
            row.platformAddressRecipients = platformAddressRecipients
            row.updatedAt = updatedAt
        }
    }

    /// The asset-lock rows the open round upserted, keyed by `outPointHex`:
    /// `false` when every upsert of the row was dropped as stale on a terminal
    /// row. An identity recipient arriving for a row that is not here is an
    /// assignment, which Rust sends in a round of its own; Platform-address
    /// recipients are never assigned and are refused.
    private var assetLockUpsertsInRound: [String: Bool] = [:]

    /// What a Core address is looked up by. Two wallets can hold the same
    /// one, and so can two accounts of a wallet, so a key can have a row of
    /// each account.
    private struct CoreAddressKey: Hashable {
        let walletId: Data
        let address: String
    }

    /// In-memory index over the rows the open changeset round has
    /// inserted into `backgroundContext` but not yet saved, keyed by the
    /// same columns the hot-path fetches filter on.
    ///
    /// Why it exists: a `FetchDescriptor` with the default
    /// `includePendingChanges == true` evaluates its predicate IN MEMORY
    /// against every unsaved insert of the target entity —
    /// `Predicate.evaluate` walks the key path per row, with a dynamic
    /// cast per step. The `#Index`/`.unique` declarations on the models
    /// only accelerate the SQL half of the fetch; the pending-changes
    /// half is always a linear scan. Because the whole round defers its
    /// `save()` to `endChangeset` (the `inChangeset` contract above), a
    /// large wallet's initial scan accumulates thousands of unsaved
    /// inserts in one round, and every subsequent fetch paid O(inserts
    /// so far) — quadratic over the round, and measured as ~99% of CPU
    /// on `serialQueue` minutes after the SPV scan itself finished.
    ///
    /// How it is used: while the index is non-nil, the lookup helpers
    /// (`fetchTransactionRow`, `fetchTxoRow`, `pendingInputRows`,
    /// `coreAddressRow`) consult it first and run their store fetch with
    /// `includePendingChanges = false`, so SQLite answers from its
    /// indexes and never triggers the in-memory scan. The single-object
    /// maps are READ-THROUGH: they hold both this round's unsaved
    /// inserts (registered at the insert site) and every row a store
    /// fetch has already resolved this round (registered by the helper).
    /// Caching store hits is not an optimization — it is load-bearing
    /// for correctness: a store-only fetch that matches an
    /// already-registered object REFRESHES that object to its store
    /// values, silently discarding the round's unsaved attribute
    /// mutations (unlike the default pending-changes fetch, which
    /// returns the object with its in-memory state; staged deletions do
    /// survive the refresh). Registering every resolution means each
    /// key touches the store at most once per round — at first touch,
    /// before the round can have mutated the object — so the refresh
    /// never has anything to discard. Both sources stay disjoint
    /// because `beginChangeset` builds the index only over a clean
    /// context. Rows deleted mid-round are filtered by `isDeleted` on
    /// both sources (index entries are deliberately never
    /// unregistered — `isDeleted` already answers the question, and it
    /// also covers deletes on paths that don't know about the index,
    /// e.g. wallet removal).
    ///
    /// Lifecycle: built by `beginChangeset`, discarded in
    /// `endChangeset`'s `defer` on both the commit and rollback paths —
    /// after a commit the cached rows are ordinary saved rows the store
    /// fetch finds on its own, and on rollback the context un-inserts /
    /// reverts every one of them, so the index dies with the round
    /// either way and never leaks state across rounds. `nil` outside a
    /// round (and inside a round that began on a dirty context — see
    /// `beginChangeset`), in which case the lookup helpers run the
    /// exact pre-index fetch, pending changes included.
    private struct ChangesetRoundIndex {
        var transactionsByTxid: [Data: PersistentTransaction] = [:]
        var txosByOutpoint: [Data: PersistentTxo] = [:]
        /// `PersistentPendingInput.outpoint` is deliberately not unique
        /// (re-org / double-spend can stack rows on one outpoint — see
        /// the model), so a key maps to the full set: this round's
        /// staged inserts, plus — once the key is in
        /// `pendingInputsFetched` — the saved rows `pendingInputRows`
        /// resolved on first touch. Read-through for the same reason as
        /// the single-object maps: the sweep phase re-points these rows
        /// by scalar, and a later store-only fetch of the key would
        /// refresh that away.
        var pendingInputsByOutpoint: [Data: [PersistentPendingInput]] = [:]
        /// Keys whose saved rows have been fetched this round — a key
        /// present here answers from `pendingInputsByOutpoint` alone.
        var pendingInputsFetched: Set<Data> = []
        /// Every account's row at the key, saved and staged: a key is here
        /// once its saved rows were read, with an empty list when there are
        /// none. All of them, because the store-only fetch that resolves one
        /// account's row matches the others' too, and a second one would
        /// refresh away what the round wrote to them.
        var coreAddresses: [CoreAddressKey: [PersistentCoreAddress]] = [:]
    }
    private var roundIndex: ChangesetRoundIndex?
    /// Address rows of the accounts the open round reset (see
    /// `resetAccountAddressPools`), by row, that the round has not written
    /// again. `persistAccountAddresses` takes a row out when it writes it; the
    /// rows still here when the round commits are deleted in that save.
    /// Emptied when the round ends, either way.
    private var roundResetCoreAddressRows: [PersistentIdentifier: PersistentCoreAddress] = [:]
    /// The accounts the open round reset, with or without rows to park. A
    /// pool write of the open round that cannot resolve one of them fails
    /// the round (see `persistAccountAddresses`). Emptied with the rows.
    private var roundResetAccountKeys: Set<AccountLookupKey> = []
    /// Number of persistence rounds committed by this handler, read and
    /// compared on `serialQueue`. The store reconcile classifies rows off
    /// this queue and applies the verdicts on it; a round committed in
    /// between may have re-credited one of them (a reorg of the spender
    /// delivers the coin back in `utxos_added`), so a flip is refused when
    /// the count moved since the rows were read, and the page is
    /// classified again.
    private(set) var committedRoundGeneration: UInt64 = 0

    /// Set when the open round advanced either half of the tombstone
    /// finality boundary — `syncedHeight` through the changeset callback or
    /// the numeric chainlock height through its extension slot — and read
    /// by `endChangeset`, which then runs `collectFinalizedSweptTombstones`
    /// once, after every slice and every sweep of the round, before the
    /// round's single save. Cleared by `beginChangeset` and `endChangeset`.
    /// Confined to `serialQueue` like all other mutable handler state.
    private var roundAdvancedFinalityBoundary = false

    /// Detached claims (`isDetached`) on inputs the open round recorded a
    /// spender of. That record says more than they do,
    /// but the round's own sweep comes after it and can still need them. So
    /// `endChangeset` deletes the ones no sweep used. Cleared by
    /// `beginChangeset` and `endChangeset`. Confined to `serialQueue`.
    private var roundOutdatedClaims: [PersistentPendingInput] = []

    /// Set when the open round could not read a coin and took it for missing.
    /// The record of a payment may then lack the link from the coin it spends,
    /// by which the next load finds the payment, so the round must not delete
    /// the payment's stored copy. Cleared by `beginChangeset`. Confined to
    /// `serialQueue`.
    private var roundMissedACoin = false

    /// The engine's credit verdicts for the open round — every `Received` /
    /// `Change` output this round's records carry that the engine did NOT
    /// credit to the owning account — keyed by the 36-byte outpoint.
    /// Delivered through the extension's
    /// `on_persist_wallet_changeset_utxo_verdicts_fn` BEFORE the changeset
    /// callback, so `upsertUtxo` consults it while it materialises the
    /// round's `utxos_added`: a row for a coin the engine never held would
    /// otherwise be written unspent, restored into the engine at the next
    /// launch, and show as a phantom balance (rust-dashcore#992). An
    /// outpoint absent here is credited — the ordinary case. Kept outside
    /// `ChangesetRoundIndex` so it survives an unindexed round. Cleared by
    /// `beginChangeset` and `endChangeset`. Confined to `serialQueue`.
    private var roundUtxoCreditVerdicts: [Data: UtxoCreditVerdictFFI] = [:]

    /// How `upsertUtxo` applied the round's verdicts — logged once, as
    /// counts, by `endChangeset`. Confined to `serialQueue`.
    private var roundUtxoCreditTally = UtxoCreditVerdictTally()

    /// Breadcrumb backfills that arrived on the serial queue while a
    /// changeset round was open. The backfill both mutates
    /// `backgroundContext` and saves it, so running it mid-round would
    /// commit the round's staged (uncommitted) writes early and break the
    /// "each Rust `store()` is one atomic transaction" invariant. Instead
    /// the request is parked here and drained by `endChangeset` once the
    /// round has committed/rolled back and `inChangeset` is clear — the
    /// backfill still completes, just cleanly outside any open round.
    /// Confined to `serialQueue` like all other mutable handler state.
    private var deferredBackfills: [(walletId: Data, items: [KeychainManager.IdentityPrivateKeyMetadata])] = []

    /// DashPay payment rows the persister callback could not stage
    /// because the owner `PersistentIdentity` row wasn't resolvable
    /// mid-round. Normally the owner is visible — the identities
    /// callback fires before the payments callback in the same Rust
    /// `store()` round, and `FetchDescriptor` sees the round's pending
    /// inserts — so this only holds rows whose owner is in neither the
    /// current round (yet) nor the store. Drained by `endChangeset`
    /// BEFORE the round's single `save()`, so parked rows commit
    /// atomically with everything else; a group whose owner is still
    /// unresolvable at that point fails the whole round (rollback +
    /// failure reported to Rust) rather than committing a lossy
    /// persist. Cleared without staging on a failed round: the Rust
    /// side rolled its in-memory entries back too, so persisting them
    /// later would fabricate history. Never survives a round either
    /// way, so it cannot grow across rounds. Confined to `serialQueue`
    /// like all other mutable handler state.
    private var deferredPaymentUpserts: [(ownerIdentityId: Data, payments: [DashPayPayment])] = []

    /// Identities a round removed, to delete once the round has committed.
    ///
    /// SwiftData fatals in `save()` when deleting an identity has to null a
    /// child's non-optional inverse (DPNS names, the DashPay rows), also when
    /// the children are deleted in that same save; see
    /// `PersistentIdentity.deleteChildrenWithRequiredInverse(in:)`. A round
    /// has one save, so it cannot delete the children first, and staging only
    /// the children's deletes in it is not safe either: SwiftData fatals when
    /// a failed round rolls them back. So the round stages no delete for a
    /// removed identity: it only unlinks the row from its wallet, and
    /// `endChangeset` deletes the identity, children first
    /// (`PersistentIdentity.deleteChildrenFirst`), right after a successful
    /// commit.
    ///
    /// The unlink is what makes the removal durable with the round. A wallet
    /// restores the identities linked to it, so if the delete after the
    /// commit fails, or the process exits before it, the leftover row is not
    /// loaded back into the wallet that removed it. A failed round rolls the
    /// unlink back and drops the list. Never survives a round. Confined to
    /// `serialQueue` like all other mutable handler state.
    private var deferredIdentityRowDeletes: [Data] = []

    /// Identities whose own profile a round removed, to delete the profile row
    /// of once the round has committed: SwiftData fatals when a failed round
    /// rolls that delete back (see `deferredIdentityRowDeletes`). The round
    /// empties the row, which is what makes the removal durable with it: an
    /// empty row is handed back to Rust as no profile. Never survives a round.
    private var deferredProfileRowDeletes: [Data] = []

    public convenience init(modelContainer: ModelContainer, network: Network? = nil) {
        self.init(
            modelContainer: modelContainer,
            network: network,
            modelFetcher: LiveModelFetcher()
        )
    }

    /// Whether this handler stores the wallets' own post-quantum Platform
    /// addresses. Decides both the declared capability bit and whether the
    /// three address slots are wired, so without it Rust holds no such
    /// address and calls none of them.
    private let storesP2pqkhAddresses: Bool

    init(
        modelContainer: ModelContainer,
        network: Network?,
        modelFetcher: ModelFetching = LiveModelFetcher(),
        storesP2pqkhAddresses: Bool = false
    ) {
        self.modelContainer = modelContainer
        self.network = network
        self.storesP2pqkhAddresses = storesP2pqkhAddresses
        self.modelFetcher = LoggingModelFetcher(reads: modelFetcher)
        self.backgroundContext = ModelContext(modelContainer)
        // Autosave off: this context is the transaction buffer for the
        // begin → changeset → sweeps → end sequence, and autosave can commit
        // its pending mutations between those callbacks. Since sweeps moved
        // to their own callback the round spans two calls, so an autosave
        // landing in between would make the watermark and the additive rows
        // durable while the removal is still unstaged — and `rollback()`
        // cannot take back a save that already happened. The handler
        // attests `ATOMIC_CHANGESETS`, which is what Rust now relies on to
        // trust the split transport, so that guarantee has to be real.
        //
        // Nothing depends on the implicit commits: every path either runs
        // inside a round, which `endChangeset` commits with its single
        // `save()`, or saves itself when `inChangeset` is clear.
        self.backgroundContext.autosaveEnabled = false
        self.trackedMasternodeContext = ModelContext(modelContainer)
        self.trackedMasternodeContext.autosaveEnabled = false
    }

    /// Synchronously run `body` on `serialQueue`.
    ///
    /// All public methods that read or write `backgroundContext`
    /// (or `loadAllocations`) must call through this helper.
    /// `sync` matches the synchronous FFI contract — the C shims
    /// need a return value before yielding back to Rust — and
    /// turns the queue into the handler's de-facto actor: only
    /// one thread runs SwiftData operations at a time.
    ///
    /// Do not call `onQueue` from another method that already
    /// runs on the queue; `DispatchQueue.sync` will deadlock on
    /// recursive entry. The internal helpers in this file all
    /// assume they are already on the queue and call
    /// `backgroundContext` directly.
    /// Every caller arrives from a Rust-owned native thread (a tokio worker,
    /// or the `pw-ffi-bigstack` thread some FFI calls run their work on), and
    /// such a thread has no autorelease pool: nothing on it ever drains, because the
    /// drain is normally done by the run loop or by GCD's own worker wrapper,
    /// and `serialQueue.sync` can execute the block right on the calling
    /// thread rather than hopping to a GCD worker.
    ///
    /// That matters here because SwiftData is Core Data underneath, and
    /// resolving a managed object hands back autoreleased Foundation objects —
    /// `-[_NSCoreManagedObjectID URIRepresentation]` alone allocates an
    /// `NSURL`, an `NSPathStore2` and two `CFString`s per call. Per input, per
    /// transaction, per block, with nothing draining them, a large wallet's
    /// initial scan accumulated 7.5 million `NSURL`s and over 2 GB before the
    /// app was killed.
    ///
    /// The pool goes inside the `sync` so it wraps exactly one unit of work
    /// and is drained before the Rust caller is resumed.
    private func onQueue<T>(_ body: () throws -> T) rethrows -> T {
        try serialQueue.sync {
            try autoreleasepool { try body() }
        }
    }

    /// Best-effort save used by callback helpers that may also be invoked
    /// outside a Rust changeset. The legacy behavior remains non-throwing,
    /// but failures are no longer invisible in exported diagnostics, and a
    /// failed save rolls the context back: with autosave off, staged rows a
    /// failed save left behind would otherwise ride the next round's single
    /// `save()` — failing that round for a reason unrelated to its content
    /// — and make `beginChangeset` run the round unindexed.
    private func saveBackgroundContextIfNeeded(
        operation: String,
        walletId: Data? = nil
    ) {
        guard !inChangeset else { return }
        do {
            try backgroundContext.save()
        } catch {
            var fields: [String: SDKLogValue] = [
                "operation": .publicText(operation)
            ]
            if let walletId {
                fields["wallet_reference"] = .reference(walletId)
            }
            SDKLogger.event(
                "persistence_save_failed",
                category: .persistence,
                severity: .error,
                fields: fields,
                error: error
            )
            backgroundContext.rollback()
        }
    }

    // MARK: - Platform Address Balances

    /// Apply an incremental BLAST balance changeset to SwiftData.
    ///
    /// BLAST sync identifies each address by its 20-byte
    /// `addressHash`. `PersistentPlatformAddress` rows are seeded by
    /// the address-emit path (`persistAccountAddresses` for
    /// PlatformPayment accounts), which knows the full DIP-0018
    /// bech32m form plus derivation metadata. This callback only
    /// refreshes the volatile fields (balance, nonce, `isUsed`). If
    /// BLAST reports balances for an address we never emitted (e.g.
    /// cache wipe between runs), we skip it — the next
    /// address-emit pass will bring the row back and the next sync
    /// will fill in the balance.
    ///
    /// The entry also carries `accountIndex` / `addressIndex`, but this
    /// callback deliberately does NOT write them: the derivation index is
    /// authoritative from the address-emit path (the row's index is fixed
    /// the moment its address is derived and never changes). A reconcile
    /// *removal* can arrive here carrying a pool-resolved `addressIndex`
    /// that conflicts with another address's true index (the Rust provider
    /// still emits the zero so the balance can't resurrect — see
    /// `commit_reconciliation`'s index-conflict removal path). Overwriting
    /// the row's index with that value would make two durable rows claim
    /// one index; on the next restore the bijection rebuild
    /// (`insert_persisted_entry`) would then drop the funded pairing and
    /// orphan its balance. So the balance path owns balance/nonce/`isUsed`
    /// only; derivation metadata stays as the address-emit path set it.
    ///
    /// Throws when a row cannot be read: only a row that is not there is
    /// skipped, or Rust would take a balance for stored that is not.
    func persistAddressBalances(
        walletId: Data,
        entries: [(UInt8, Data, UInt64, UInt32, UInt32, UInt32, UInt64)]
    ) throws {
        try onQueue {
            // `accountIndex` / `addressIndex` (tuple slots 5 and 6) are
            // intentionally ignored — see the note above.
            for (_, addressHash, balance, nonce, _, _, asOfHeight) in entries {
                // Scope by walletId + hash: a hash-only predicate can match
                // another wallet's row in a multi-wallet store (same seed
                // imported on coin-type-sharing networks, watch-only
                // duplicates).
                let descriptor = FetchDescriptor<PersistentPlatformAddress>(
                    predicate: #Predicate {
                        $0.walletId == walletId && $0.addressHash == addressHash
                    }
                )
                guard let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                    continue
                }
                existing.balance = balance
                existing.nonce = nonce
                // Balance height pin — persisted verbatim so the load
                // path can hand it back to Rust (delta-replay gating).
                existing.lastSeenHeight = asOfHeight
                if balance > 0 || nonce > 0 {
                    existing.isUsed = true
                }
                existing.lastUpdated = Date()
            }

            // No save() here — this handler runs inside the Rust-side
            // changeset round, which is bracketed by changesetBegin /
            // changesetEnd; the atomic save fires in endChangeset.
        }
    }

    // MARK: - Asset locks

    /// `AssetLockStatus` wire value for `InstantSendLocked`
    /// (`wallet::asset_lock::tracked`: Built 0, Broadcast 1,
    /// InstantSendLocked 2, ChainLocked 3, Consumed 4,
    /// RecoveredFromChain 5). At this value and above the network has
    /// locked — or the chain has buried — the lock's funding inputs, so
    /// every TXO the lock spends is gone for good. Mirrors the Kotlin
    /// handler's `ASSET_LOCK_STATUS_INSTANT_SEND_LOCKED`.
    private static let assetLockStatusInstantSendLocked = 2

    /// Wire-order (little-endian) funding txid of the asset lock whose
    /// outpoint is stored as `<txid display hex>:<vout>` — the encoding
    /// `PersistentAssetLock.encodeOutPoint` writes. `PersistentTransaction`
    /// stores its `txid` in wire order, so the display hex is decoded and
    /// reversed before it can be matched against one. Returns `nil` for a
    /// row whose outpoint string is not decodable.
    private static func assetLockFundingTxid(outPointHex: String) -> Data? {
        guard let displayHex = outPointHex.split(separator: ":").first,
              let displayTxid = Data(hexString: String(displayHex)) else {
            return nil
        }
        return Data(displayTxid.reversed())
    }

    /// Apply an `AssetLockChangeSet` projection to SwiftData.
    ///
    /// The Rust-side asset-lock manager emits a changeset on every
    /// status transition (`Built → Broadcast → InstantSendLocked →
    /// ChainLocked`) and on consumption (the registration flow drops
    /// the row once the IdentityCreate state transition lands). Each
    /// `upsert` maps onto a `PersistentAssetLock` row keyed by
    /// `outPointHex` (the 36-byte outpoint encoded as
    /// `<txid_display_hex>:<vout>`); each `removed` entry deletes the
    /// matching row. `RegistrationProgressView` watches these rows
    /// via `@Query` to drive the stage progress bar.
    ///
    /// No `save()` here — bracketed by `beginChangeset` /
    /// `endChangeset` from the Rust `store()` round.
    ///
    /// Returns `false` when the spend-visibility reconcile below could not
    /// read the TXOs a now-final lock consumed. That failure is not
    /// skippable: `Consumed` is terminal, so committing the status while
    /// its funding TXOs stay `isSpent == false` leaves a phantom UTXO with
    /// no future callback to repair it. A `false` return fails the Rust
    /// round, which rolls the changeset back and re-emits the status.
    func persistAssetLocks(
        walletId: Data,
        upserts: [AssetLockEntrySnapshot],
        removed: [Data]
    ) -> Bool {
        onQueue {
            var allPersisted = true
            for entry in upserts {
                let outPointHex = entry.outPointHex
                let descriptor = FetchDescriptor<PersistentAssetLock>(
                    predicate: #Predicate { $0.outPointHex == outPointHex }
                )
                let existingRecord: PersistentAssetLock?
                do {
                    existingRecord = try modelFetcher.fetch(descriptor, in: backgroundContext).first
                    if let operationId = entry.operationId {
                        guard operationId.count == 16 else { throw AssetLockPersistenceError.malformedRecord }
                        let sameOperation = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                            $0.walletId == walletId && $0.operationId == operationId
                        })
                        if try modelFetcher.fetch(sameOperation, in: backgroundContext).contains(where: {
                            $0.outPointHex != outPointHex
                        }) { throw AssetLockPersistenceError.duplicateOperationId }
                        if let previousId = existingRecord?.operationId, previousId != operationId {
                            throw AssetLockPersistenceError.duplicateOperationId
                        }
                    }
                    if let incoming = entry.identityRecipient, incoming.count != 32 {
                        throw AssetLockPersistenceError.malformedRecord
                    }
                    if let incoming = entry.platformAddressRecipients,
                       !Self.isPlatformAddressRecipientsRecord(incoming) {
                        throw AssetLockPersistenceError.malformedRecord
                    }
                    if let existing = existingRecord,
                       let conflict = Self.recipientConflict(of: entry, with: existing) {
                        let statusBefore =
                            assetLockRowBeforeRound[outPointHex]?.statusRaw ?? existing.statusRaw
                        guard Self.isTerminalAssetLockStatus(statusBefore) else { throw conflict }
                        // A stale snapshot for a row consumed before the
                        // round: skipped whole, as the SQLite store does.
                        if inChangeset, assetLockUpsertsInRound[outPointHex] == nil {
                            assetLockUpsertsInRound[outPointHex] = false
                        }
                        continue
                    }
                } catch {
                    allPersisted = false
                    continue
                }
                if let existing = existingRecord {
                    if inChangeset, assetLockRowBeforeRound[outPointHex] == nil {
                        assetLockRowBeforeRound[outPointHex] = AssetLockRowBeforeRound(existing)
                    }
                    // Consumed (4), DrainCompleted (6) and Refunded (7) are
                    // final: never let a stale snapshot regress them
                    // (`isStaleAssetLockStatus`). Writers race:
                    // the wallet-event adapter's batched drain can deliver a
                    // stale reconstruction/enrichment snapshot AFTER the
                    // live flow's synchronous consumption write, and this
                    // upsert is otherwise last-write-wins. Mirrors the same
                    // guard in `AssetLockChangeSet::merge` and the
                    // rs-platform-wallet-storage sqlite upsert; all other
                    // transitions stay last-write-wins because non-terminal
                    // statuses legitimately move both ways.
                    if Self.isStaleAssetLockStatus(entry.statusRaw, over: existing.statusRaw) {
                        if inChangeset, assetLockUpsertsInRound[outPointHex] == nil {
                            assetLockUpsertsInRound[outPointHex] = false
                        }
                        continue
                    }
                    existing.walletId = walletId
                    existing.transactionBytes = entry.transactionBytes
                    existing.fundingTypeRaw = entry.fundingTypeRaw
                    existing.identityIndexRaw = entry.identityIndexRaw
                    existing.accountIndexRaw = entry.accountIndexRaw
                    existing.amountDuffs = entry.amountDuffs
                    existing.statusRaw = entry.statusRaw
                    existing.proofBytes = entry.proofBytes
                    existing.operationId = entry.operationId ?? existing.operationId
                    existing.shieldedRecipientRaw43 =
                        entry.shieldedRecipientRaw43 ?? existing.shieldedRecipientRaw43
                    // A recorded recipient is never replaced.
                    existing.identityRecipient = existing.identityRecipient ?? entry.identityRecipient
                    existing.platformAddressRecipients =
                        existing.platformAddressRecipients ?? entry.platformAddressRecipients
                    existing.updatedAt = Date()
                } else {
                    let record = PersistentAssetLock(
                        outPointHex: outPointHex,
                        walletId: walletId,
                        transactionBytes: entry.transactionBytes,
                        fundingTypeRaw: entry.fundingTypeRaw,
                        identityIndexRaw: entry.identityIndexRaw,
                        accountIndexRaw: entry.accountIndexRaw,
                        amountDuffs: entry.amountDuffs,
                        statusRaw: entry.statusRaw,
                        proofBytes: entry.proofBytes,
                        operationId: entry.operationId,
                        shieldedRecipientRaw43: entry.shieldedRecipientRaw43,
                        identityRecipient: entry.identityRecipient,
                        platformAddressRecipients: entry.platformAddressRecipients
                    )
                    backgroundContext.insert(record)
                }
                if inChangeset { assetLockUpsertsInRound[outPointHex] = true }

                // Spend-visibility reconcile (mirror of the Kotlin handler's
                // onPersistAssetLockUpsert): an asset-lock tx burns its value
                // into the special-tx payload and often has no wallet-owned
                // standard output, so SPV block matching can miss it — the
                // spender's transaction row then never leaves mempool context
                // and resolveInputOutpoint's in-block flip never runs, leaving
                // the funding TXOs isSpent=false forever. The lock's
                // own STATUS keeps arriving via this callback; from
                // InstantSendLocked (2) the network has locked the inputs, so
                // flip the TXOs already linked to this lock's funding tx.
                if entry.statusRaw >= Self.assetLockStatusInstantSendLocked,
                   let wireTxid = Self.assetLockFundingTxid(outPointHex: entry.outPointHex) {
                    let staleDescriptor = FetchDescriptor<PersistentTxo>(
                        predicate: #Predicate {
                            $0.spendingTransaction?.txid == wireTxid && $0.isSpent == false
                        }
                    )
                    do {
                        for txo in try modelFetcher.fetch(staleDescriptor, in: backgroundContext) {
                            txo.isSpent = true
                            txo.lastUpdated = Date()
                        }
                    } catch {
                        print("⚠️ persistAssetLocks: stale-TXO fetch failed for \(entry.outPointHex) — failing the round so the lock status does not commit ahead of its spend flags: \(error)")
                        allPersisted = false
                    }
                }
            }

            for outPointHex in removed {
                let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPointHex)
                let descriptor = FetchDescriptor<PersistentAssetLock>(
                    predicate: #Predicate { $0.outPointHex == hex }
                )
                let existingRecord: PersistentAssetLock?
                do {
                    existingRecord = try modelFetcher.fetch(descriptor, in: backgroundContext).first
                } catch {
                    allPersisted = false
                    continue
                }
                if let existing = existingRecord {
                    // Same terminal rule as the upsert guard above: a
                    // consumed row is deliberately retained for
                    // historical lookup, and neither removal producer can
                    // legitimately name one — a Built row rejected at
                    // broadcast (`untrack_asset_lock`) never got that far,
                    // and a sweep of the funding transaction only
                    // tombstones entries still tracked, which a consumed
                    // lock no longer is. A removal reaching a consumed row
                    // is by construction a stale write.
                    // `AssetLockChangeSet::merge` guarantees one call never
                    // carries an upsert and a removal for the same
                    // outpoint, so the upserts-then-removals order above is
                    // layout, not load-bearing sequencing.
                    if Self.isTerminalAssetLockStatus(existing.statusRaw) {
                        continue
                    }
                    backgroundContext.delete(existing)
                }
            }
            return allPersisted
        }
    }

    /// UUID sidecar for the frozen legacy FFI row. The base upsert and this
    /// association are saved together by endChangeset; a UUID can never change.
    func persistAssetLockOperationId(walletId: Data, outPoint: Data, operationId: Data) throws {
        try onQueue {
            guard inChangeset else { throw AssetLockPersistenceError.requiresChangeset }
            guard outPoint.count == 36, operationId.count == 16 else {
                throw AssetLockPersistenceError.malformedRecord
            }
            let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPoint)
            let descriptor = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.outPointHex == hex
            })
            guard let record = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                throw AssetLockPersistenceError.missingRecord
            }
            if let previous = record.operationId, previous != operationId {
                throw AssetLockPersistenceError.duplicateOperationId
            }
            let sameOperation = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.operationId == operationId
            })
            guard try !modelFetcher.fetch(sameOperation, in: backgroundContext).contains(where: {
                $0.outPointHex != hex
            }) else { throw AssetLockPersistenceError.duplicateOperationId }
            record.operationId = operationId
        }
    }

    /// Shielded-recipient sidecar for the frozen legacy FFI row, saved with
    /// the base upsert by endChangeset. Like the UUID, a recorded recipient can
    /// never change: a resume must pay the recipient the lock was built for.
    func persistAssetLockShieldedRecipient(walletId: Data, outPoint: Data, recipientRaw43: Data) throws {
        try onQueue {
            guard inChangeset else { throw AssetLockPersistenceError.requiresChangeset }
            guard outPoint.count == 36, recipientRaw43.count == 43 else {
                throw AssetLockPersistenceError.malformedRecord
            }
            let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPoint)
            let descriptor = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.outPointHex == hex
            })
            guard let record = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                throw AssetLockPersistenceError.missingRecord
            }
            if let previous = record.shieldedRecipientRaw43, previous != recipientRaw43 {
                throw AssetLockPersistenceError.conflictingShieldedRecipient
            }
            record.shieldedRecipientRaw43 = recipientRaw43
        }
    }

    /// A missing base row is a failed read, not evidence of a legacy nil
    /// recipient; a stored value of the wrong size is corruption, not absence.
    func loadAssetLockShieldedRecipient(walletId: Data, outPoint: Data) throws -> Data? {
        try onQueue {
            guard outPoint.count == 36 else { throw AssetLockPersistenceError.malformedRecord }
            let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPoint)
            let descriptor = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.outPointHex == hex
            })
            guard let record = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                throw AssetLockPersistenceError.missingRecord
            }
            if let recipient = record.shieldedRecipientRaw43, recipient.count != 43 {
                throw AssetLockPersistenceError.malformedRecord
            }
            return record.shieldedRecipientRaw43
        }
    }

    /// Identity-recipient sidecar for the frozen legacy FFI row: the identity
    /// an unbound identity top-up was built or assigned to pay.
    ///
    /// With the row's upsert in the same round it is saved with it by
    /// endChangeset. Storing the recorded identity again succeeds; another
    /// identity is refused, except on a row that was consumed before this
    /// round, where the whole snapshot is stale: every field its upsert
    /// staged goes back to the stored row and the recorded recipient is kept,
    /// as the SQLite store skips the row. A status the same round staged does
    /// not count. When the upsert itself was dropped as stale, so is its
    /// recipient.
    ///
    /// Without one it is an assignment: it fills or repeats the recipient of
    /// an existing row. Repeating the recorded identity succeeds whatever the
    /// row's status, as the SQLite store answers `AlreadyRecorded`; filling a
    /// consumed row or naming another identity is refused, as is a missing row.
    func persistAssetLockIdentityRecipient(walletId: Data, outPoint: Data, identityId: Data) throws {
        try onQueue {
            guard inChangeset else { throw AssetLockPersistenceError.requiresChangeset }
            guard outPoint.count == 36, identityId.count == 32 else {
                throw AssetLockPersistenceError.malformedRecord
            }
            let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPoint)
            let descriptor = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.outPointHex == hex
            })
            guard let record = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                throw AssetLockPersistenceError.missingRecord
            }
            guard let upsertApplied = assetLockUpsertsInRound[hex] else {
                if record.identityRecipient == identityId { return }
                if Self.isTerminalAssetLockStatus(record.statusRaw) {
                    throw AssetLockPersistenceError.assignmentOnConsumedLock
                }
                if let previous = record.identityRecipient, previous != identityId {
                    throw AssetLockPersistenceError.conflictingIdentityRecipient
                }
                record.identityRecipient = identityId
                return
            }
            guard upsertApplied else { return }
            if let previous = record.identityRecipient, previous != identityId {
                // A row this round inserted has no stored state: it was live
                // before the round, so its conflict is refused.
                guard let before = assetLockRowBeforeRound[hex],
                      Self.isTerminalAssetLockStatus(before.statusRaw) else {
                    throw AssetLockPersistenceError.conflictingIdentityRecipient
                }
                // A stale snapshot for a row consumed before the round: the
                // whole snapshot is skipped, as the SQLite store does, so the
                // fields its upsert staged go back to the stored row.
                before.restore(record)
                return
            }
            record.identityRecipient = identityId
        }
    }

    /// A missing base row is a failed read, not evidence of a lock without a
    /// recipient; a stored value of the wrong size is corruption, not absence.
    func loadAssetLockIdentityRecipient(walletId: Data, outPoint: Data) throws -> Data? {
        try onQueue {
            guard outPoint.count == 36 else { throw AssetLockPersistenceError.malformedRecord }
            let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPoint)
            let descriptor = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.outPointHex == hex
            })
            guard let record = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                throw AssetLockPersistenceError.missingRecord
            }
            if let recipient = record.identityRecipient, recipient.count != 32 {
                throw AssetLockPersistenceError.malformedRecord
            }
            return record.identityRecipient
        }
    }

    /// Platform-address-recipient sidecar for the frozen legacy FFI row: the
    /// addresses an external Platform-address funding was built to pay, in
    /// Rust's opaque form, stored as given.
    ///
    /// Always saved with the row's upsert by endChangeset, so a row never
    /// commits without its payees: Rust records them only when it builds the
    /// lock and never assigns them to a stored row, so a round without that
    /// upsert is refused. Storing the recorded bytes again succeeds; others
    /// are refused, except on a row that was consumed before this round, where
    /// the whole snapshot is stale and skipped, as for the identity recipient.
    /// They are dropped with an upsert that was itself dropped as stale.
    func persistAssetLockPlatformAddressRecipients(walletId: Data, outPoint: Data, recipients: Data) throws {
        try onQueue {
            guard inChangeset else { throw AssetLockPersistenceError.requiresChangeset }
            guard outPoint.count == 36, Self.isPlatformAddressRecipientsRecord(recipients) else {
                throw AssetLockPersistenceError.malformedRecord
            }
            let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPoint)
            let descriptor = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.outPointHex == hex
            })
            guard let record = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                throw AssetLockPersistenceError.missingRecord
            }
            guard let upsertApplied = assetLockUpsertsInRound[hex] else {
                throw AssetLockPersistenceError.recipientsWithoutUpsert
            }
            guard upsertApplied else { return }
            if let previous = record.platformAddressRecipients, previous != recipients {
                guard let before = assetLockRowBeforeRound[hex],
                      Self.isTerminalAssetLockStatus(before.statusRaw) else {
                    throw AssetLockPersistenceError.conflictingPlatformAddressRecipients
                }
                before.restore(record)
                return
            }
            record.platformAddressRecipients = recipients
        }
    }

    /// A missing base row is a failed read, not evidence of a lock without
    /// recipients, which would resume as the wallet's own; a stored value of
    /// an impossible size is corruption, not absence. Whether the bytes can be
    /// read is Rust's call.
    func loadAssetLockPlatformAddressRecipients(walletId: Data, outPoint: Data) throws -> Data? {
        try onQueue {
            guard outPoint.count == 36 else { throw AssetLockPersistenceError.malformedRecord }
            let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPoint)
            let descriptor = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.outPointHex == hex
            })
            guard let record = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                throw AssetLockPersistenceError.missingRecord
            }
            if let recipients = record.platformAddressRecipients,
               !Self.isPlatformAddressRecipientsRecord(recipients) {
                throw AssetLockPersistenceError.malformedRecord
            }
            return record.platformAddressRecipients
        }
    }

    /// The sizes the callback contract allows for a recipient record.
    private static func isPlatformAddressRecipientsRecord(_ recipients: Data) -> Bool {
        (1...Int(PLATFORM_WALLET_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_LEN)).contains(recipients.count)
    }

    /// The recorded recipient `entry` would change on `stored`, if any: one
    /// that is stored never changes.
    private static func recipientConflict(
        of entry: AssetLockEntrySnapshot, with stored: PersistentAssetLock
    ) -> AssetLockPersistenceError? {
        if let incoming = entry.identityRecipient, let recorded = stored.identityRecipient,
           recorded != incoming {
            return .conflictingIdentityRecipient
        }
        if let incoming = entry.platformAddressRecipients, let recorded = stored.platformAddressRecipients,
           recorded != incoming {
            return .conflictingPlatformAddressRecipients
        }
        return nil
    }

    /// Consumed (4), DrainCompleted (6) and Refunded (7) are the terminal lock
    /// statuses (Rust's `AssetLockStatus::is_consumed`).
    private static func isTerminalAssetLockStatus(_ statusRaw: Int) -> Bool {
        statusRaw == 4 || isAssetLockReceiptStatus(statusRaw)
    }

    /// DrainCompleted (6) and Refunded (7) also say how the lock was used
    /// (Rust's `AssetLockStatus::is_completion_receipt`).
    private static func isAssetLockReceiptStatus(_ statusRaw: Int) -> Bool {
        statusRaw == 6 || statusRaw == 7
    }

    /// Whether a snapshot at `incoming` is too old for a row stored at
    /// `stored`, by the rule of Rust's `AssetLockChangeSet::merge`: nothing
    /// replaces a receipt, and only another terminal status, which may be a
    /// receipt, replaces Consumed. If a refund's receipt were overwritten, the
    /// row would say that the recipients it records were paid.
    private static func isStaleAssetLockStatus(_ incoming: Int, over stored: Int) -> Bool {
        if isAssetLockReceiptStatus(stored) { return incoming != stored }
        return isTerminalAssetLockStatus(stored) && !isTerminalAssetLockStatus(incoming)
    }

    /// A missing base row is a failed read, not evidence of a legacy nil UUID.
    func loadAssetLockOperationId(walletId: Data, outPoint: Data) throws -> Data? {
        try onQueue {
            guard outPoint.count == 36 else { throw AssetLockPersistenceError.malformedRecord }
            let hex = PersistentAssetLock.encodeOutPoint(rawBytes: outPoint)
            let descriptor = FetchDescriptor<PersistentAssetLock>(predicate: #Predicate {
                $0.walletId == walletId && $0.outPointHex == hex
            })
            guard let record = try modelFetcher.fetch(descriptor, in: backgroundContext).first else {
                throw AssetLockPersistenceError.missingRecord
            }
            if let operationId = record.operationId, operationId.count != 16 {
                throw AssetLockPersistenceError.malformedRecord
            }
            return record.operationId
        }
    }

    /// Persist created/updated invitations (Sent-invitations bridge). Mirrors
    /// `persistAssetLocks`, simpler — POD entries, no owned buffers. Runs
    /// entirely on `onQueue`, body **inline** (never re-enter `onQueue` — a
    /// recursive `serialQueue.sync` deadlocks); **no `save()` here**
    /// (`endChangeset` commits the round). Sets `walletId` on BOTH the insert
    /// and update branch (the view's `@Query` filters on it). The removal path
    /// keys via the same `encodeOutPoint` display form the upsert stores (the
    /// T1 seam), so an upsert and a later removal of the same outpoint match.
    /// Returns `true` iff every upsert/removal was applied. A `false` return
    /// drives the callback to signal `store()` failure, and `create_invitation`
    /// then does not send the funding transaction: it stores the invitation in
    /// one round with its asset lock and address pool before the broadcast.
    /// SwiftData is the sole UI source (no Rust→Swift rehydrate), so a silently
    /// skipped upsert would fund an invitation missing from the Sent list.
    func persistInvitations(
        walletId: Data,
        upserts: [InvitationEntrySnapshot],
        removed: [Data]
    ) -> Bool {
        onQueue {
            // A fetch failure on any row drops that mutation; report it so the
            // round rolls back rather than half-committing. The commit itself is
            // the shared changeset `save()` in `endChangeset`, which reports a
            // failed save as a failed round; nothing is saved here.
            var allPersisted = true
            for entry in upserts {
                let outPointHex = entry.outPointHex
                let descriptor = FetchDescriptor<PersistentInvitation>(
                    predicate: #Predicate { $0.outPointHex == outPointHex }
                )
                let existing: PersistentInvitation?
                do {
                    existing = try backgroundContext.fetch(descriptor).first
                } catch {
                    SDKLogger.event(
                        "persistence_invitation_fetch_failed",
                        category: .persistence,
                        severity: .error,
                        fields: [
                            "operation": .publicText("upsert"),
                            "outpoint_reference": .referenceString(outPointHex),
                            "wallet_reference": .reference(walletId),
                        ],
                        error: error,
                        redacting: [outPointHex]
                    )
                    allPersisted = false
                    continue
                }
                if let existing {
                    existing.walletId = walletId
                    existing.rawOutPoint = entry.rawOutPoint
                    existing.fundingIndexRaw = entry.fundingIndexRaw
                    existing.amountDuffs = entry.amountDuffs
                    existing.expiryUnix = entry.expiryUnix
                    existing.createdAtSecs = entry.createdAtSecs
                    existing.hasInviter = entry.hasInviter
                    existing.statusRaw = entry.statusRaw
                    existing.updatedAt = Date()
                } else {
                    let record = PersistentInvitation(
                        outPointHex: outPointHex,
                        rawOutPoint: entry.rawOutPoint,
                        walletId: walletId,
                        fundingIndexRaw: entry.fundingIndexRaw,
                        amountDuffs: entry.amountDuffs,
                        expiryUnix: entry.expiryUnix,
                        createdAtSecs: entry.createdAtSecs,
                        hasInviter: entry.hasInviter,
                        statusRaw: entry.statusRaw
                    )
                    backgroundContext.insert(record)
                }
            }

            for rawOutPoint in removed {
                let hex = PersistentAssetLock.encodeOutPoint(rawBytes: rawOutPoint)
                let descriptor = FetchDescriptor<PersistentInvitation>(
                    predicate: #Predicate { $0.outPointHex == hex }
                )
                do {
                    if let existing = try backgroundContext.fetch(descriptor).first {
                        backgroundContext.delete(existing)
                    }
                } catch {
                    SDKLogger.event(
                        "persistence_invitation_fetch_failed",
                        category: .persistence,
                        severity: .error,
                        fields: [
                            "operation": .publicText("remove"),
                            "outpoint_reference": .referenceString(hex),
                            "wallet_reference": .reference(walletId),
                        ],
                        error: error,
                        redacting: [hex]
                    )
                    allPersisted = false
                }
            }
            return allPersisted
        }
    }

    /// Mirror the DPNS username-marketplace rows onto `PersistentDPNSName`.
    ///
    /// Rows are keyed the same way `upsertDPNSNames` keys the label cache
    /// (`(networkRaw, normalizedParentDomainName, normalizedLabel, identity)`),
    /// so a marketplace row and the identity label snapshot converge on
    /// ONE row per name and identity rather than two competing ones. A name
    /// traded between two identities on this device arrives as a row for
    /// each, and neither touches the other's. The difference is
    /// which columns each owns: the identity snapshot owns
    /// `label`/`acquiredAt`, this owns the marketplace section.
    ///
    /// Unlike the label cache this carries the real parent domain (the
    /// FFI forwards it), so no `"dash"` default is stamped here.
    /// Marketplace rows own only the marketplace columns; `isOwned` remains
    /// exclusively controlled by the canonical identity snapshot. A row first
    /// observed here is initialized fail-closed as not owned until such a
    /// snapshot includes it.
    ///
    /// A row whose owning identity isn't in the store yet is logged and
    /// skipped rather than failing the round: the relationship is
    /// non-optional, the Rust side treats a failed marketplace store as
    /// self-healing (the next sync pass re-emits the same rows), and
    /// rolling the round back would also discard the identity insert that
    /// makes the next pass succeed. A genuine SwiftData fetch failure DOES
    /// fail the round, matching `persistInvitations`.
    ///
    /// A `removed` key clears the marketplace section (and only it) of that
    /// identity's row for the document: the label cache belongs to the
    /// identity snapshot, so dropping the whole row here would destroy state
    /// this callback does not own. A cleared row reads as "not tracked" via
    /// `documentIdBase58 == nil`, which is what
    /// `PersistentDPNSName.saleStatus` gates on.
    ///
    /// Runs entirely on `onQueue`, body inline (never re-enter `onQueue`);
    /// no `save()` here — `endChangeset` commits the round.
    func persistDpnsNameStates(
        walletId: Data,
        upserts: [DpnsNameStateSnapshot],
        removed: [(documentIdBase58: String, walletIdentityId: Data)]
    ) -> Bool {
        onQueue {
            var allPersisted = true

            for entry in upserts {
                let identityId = entry.walletIdentityId
                let identityDescriptor = FetchDescriptor<PersistentIdentity>(
                    predicate: #Predicate { $0.identityId == identityId }
                )
                let identityRow: PersistentIdentity?
                do {
                    identityRow = try backgroundContext.fetch(identityDescriptor).first
                } catch {
                    SDKLogger.event(
                        "persistence_dpns_identity_fetch_failed",
                        category: .persistence,
                        severity: .error,
                        fields: [
                            "identity_reference": .reference(identityId),
                            "label_reference": .referenceString(entry.label),
                            "wallet_reference": .reference(walletId),
                        ],
                        error: error,
                        redacting: [identityId.toBase58String(), entry.label]
                    )
                    allPersisted = false
                    continue
                }
                guard let identityRow else {
                    // Not an error: the identity row simply isn't staged
                    // yet. The next marketplace sync pass re-emits this row.
                    SDKLogger.event(
                        "persistence_dpns_deferred",
                        category: .persistence,
                        severity: .warning,
                        fields: [
                            "identity_reference": .reference(identityId),
                            "label_reference": .referenceString(entry.label),
                            "reason": .publicText("identity_missing"),
                            "wallet_reference": .reference(walletId),
                        ]
                    )
                    continue
                }

                let networkRaw = identityRow.networkRaw
                let normalizedLabel = entry.normalizedLabel
                let normalizedParent = entry.normalizedParentDomainName
                let descriptor = FetchDescriptor<PersistentDPNSName>(
                    predicate: #Predicate {
                        $0.networkRaw == networkRaw
                            && $0.normalizedParentDomainName == normalizedParent
                            && $0.normalizedLabel == normalizedLabel
                            && $0.identity.identityId == identityId
                    }
                )
                let existing: PersistentDPNSName?
                do {
                    existing = try backgroundContext.fetch(descriptor).first
                } catch {
                    SDKLogger.event(
                        "persistence_dpns_state_fetch_failed",
                        category: .persistence,
                        severity: .error,
                        fields: [
                            "label_reference": .referenceString(normalizedLabel),
                            "operation": .publicText("upsert"),
                            "wallet_reference": .reference(walletId),
                        ],
                        error: error,
                        redacting: [normalizedLabel]
                    )
                    allPersisted = false
                    continue
                }

                let row: PersistentDPNSName
                if let existing {
                    row = existing
                } else {
                    // No label-cache row yet (a name observed by the
                    // marketplace sweep before the identity snapshot
                    // carried it). The FFI forwards the NORMALIZED parent
                    // domain only, so it seeds both the display and the
                    // normalized column — identical for "dash", DPNS's
                    // only top-level domain today, and the init re-runs
                    // the (idempotent) normalization for the index column.
                    row = PersistentDPNSName(
                        identity: identityRow,
                        label: entry.label,
                        parentDomainName: entry.normalizedParentDomainName,
                        isOwned: false
                    )
                    backgroundContext.insert(row)
                }

                // The display label can gain corrected casing between
                // flushes for the same normalized form; the normalized
                // index columns don't move, so the unique constraint holds.
                if row.label != entry.label {
                    row.label = entry.label
                }
                row.documentIdBase58 = entry.documentIdBase58
                row.priceCredits = entry.priceCredits.map { Int64(bitPattern: $0) }
                row.saleStatusRaw = entry.statusRaw
                row.counterpartyIdBase58 = entry.counterpartyIdBase58
                row.documentCreatedAtMs = entry.createdAtMs
                row.documentUpdatedAtMs = entry.updatedAtMs
                row.documentTransferredAtMs = entry.transferredAtMs
                row.marketplaceUpdatedAt = entry.lastSyncedAtMs
                row.lastUpdated = Date()
            }

            for (documentId, identityId) in removed {
                let descriptor = FetchDescriptor<PersistentDPNSName>(
                    predicate: #Predicate {
                        $0.documentIdBase58 == documentId
                            && $0.identity.identityId == identityId
                    }
                )
                do {
                    for row in try backgroundContext.fetch(descriptor) {
                        // Clear only the marketplace section — the label
                        // cache is the identity snapshot's to own.
                        row.documentIdBase58 = nil
                        row.priceCredits = nil
                        row.saleStatusRaw = 0
                        row.counterpartyIdBase58 = nil
                        row.documentCreatedAtMs = nil
                        row.documentUpdatedAtMs = nil
                        row.documentTransferredAtMs = nil
                        row.marketplaceUpdatedAt = 0
                        row.lastUpdated = Date()
                    }
                } catch {
                    SDKLogger.event(
                        "persistence_dpns_state_fetch_failed",
                        category: .persistence,
                        severity: .error,
                        fields: [
                            "document_reference": .referenceString(documentId),
                            "identity_reference": .reference(identityId),
                            "operation": .publicText("remove"),
                            "wallet_reference": .reference(walletId),
                        ],
                        error: error,
                        redacting: [documentId, identityId.toBase58String()]
                    )
                    allPersisted = false
                }
            }

            return allPersisted
        }
    }

    /// Load all persisted tracked asset locks for a wallet — used by
    /// the wallet load path to rebuild `unused_asset_locks` on the
    /// Rust side so an in-flight registration that was interrupted by
    /// an app kill can resume from the latest status without
    /// rebroadcasting the asset-lock transaction. Throws on unreadable or malformed
    /// rows: an empty result must never hide a previously dispatched operation.
    public func loadCachedAssetLocks(walletId: Data) throws -> [AssetLockEntrySnapshot] {
        try onQueue { try loadCachedAssetLocksOnQueue(walletId: walletId) }
    }

    /// On-queue implementation reused by the load-wallet-list path
    /// without re-entering `onQueue`.
    func loadCachedAssetLocksOnQueue(walletId: Data) throws -> [AssetLockEntrySnapshot] {
        let descriptor = FetchDescriptor<PersistentAssetLock>(
            predicate: PersistentAssetLock.predicate(walletId: walletId)
        )
        let records = try modelFetcher.fetch(descriptor, in: backgroundContext)
        var operationIds = Set<Data>()
        return try records.map { record in
            guard decodeOutPointHex(record.outPointHex) != nil,
                  !record.transactionBytes.isEmpty,
                  (0...5).contains(record.fundingTypeRaw),
                  (0...7).contains(record.statusRaw) else {
                throw AssetLockPersistenceError.malformedRecord
            }
            if let operationId = record.operationId {
                guard operationId.count == 16 else { throw AssetLockPersistenceError.malformedRecord }
                guard operationIds.insert(operationId).inserted else {
                    throw AssetLockPersistenceError.duplicateOperationId
                }
            }
            if let recipient = record.shieldedRecipientRaw43, recipient.count != 43 {
                throw AssetLockPersistenceError.malformedRecord
            }
            if let recipient = record.identityRecipient, recipient.count != 32 {
                throw AssetLockPersistenceError.malformedRecord
            }
            if let recipients = record.platformAddressRecipients,
               !Self.isPlatformAddressRecipientsRecord(recipients) {
                throw AssetLockPersistenceError.malformedRecord
            }
            return AssetLockEntrySnapshot(
                outPointHex: record.outPointHex,
                transactionBytes: record.transactionBytes,
                fundingTypeRaw: record.fundingTypeRaw,
                identityIndexRaw: record.identityIndexRaw,
                accountIndexRaw: record.accountIndexRaw,
                amountDuffs: record.amountDuffs,
                statusRaw: record.statusRaw,
                proofBytes: record.proofBytes,
                operationId: record.operationId,
                shieldedRecipientRaw43: record.shieldedRecipientRaw43,
                identityRecipient: record.identityRecipient,
                platformAddressRecipients: record.platformAddressRecipients
            )
        }
    }

    /// Owned snapshot of an `AssetLockEntryFFI` row. Same lifetime
    /// rationale as `IdentityEntrySnapshot` — the callback copies
    /// every byte buffer into owned `Data` before invoking the
    /// handler, so the handler runs against pure-Swift values
    /// regardless of when the Rust-side allocation gets reclaimed.
    public struct AssetLockEntrySnapshot {
        public let outPointHex: String
        public let transactionBytes: Data
        public let fundingTypeRaw: Int
        public let identityIndexRaw: Int32
        public let accountIndexRaw: Int32
        public let amountDuffs: Int64
        public let statusRaw: Int
        public let proofBytes: Data?
        public var operationId: Data? = nil
        /// Raw 43-byte Orchard recipient of a shielded funding; see
        /// `PersistentAssetLock.shieldedRecipientRaw43`.
        public var shieldedRecipientRaw43: Data? = nil
        /// 32-byte identity an unbound identity top-up pays; see
        /// `PersistentAssetLock.identityRecipient`.
        public var identityRecipient: Data? = nil
        /// Opaque record of the Platform addresses an external funding pays;
        /// see `PersistentAssetLock.platformAddressRecipients`.
        public var platformAddressRecipients: Data? = nil
    }

    /// Owned snapshot of an `InvitationEntryFFI` row. All-POD — the callback
    /// copies the outpoint bytes into owned `Data` (`rawOutPoint`) and
    /// precomputes the display-form key (`outPointHex`) before invoking the
    /// handler, so the handler runs against pure-Swift values regardless of when
    /// the Rust-side buffer is reclaimed.
    public struct InvitationEntrySnapshot {
        public let outPointHex: String
        public let rawOutPoint: Data
        public let fundingIndexRaw: Int
        public let amountDuffs: Int64
        public let expiryUnix: Int
        public let createdAtSecs: Int
        public let hasInviter: Bool
        public let statusRaw: Int
    }

    /// Owned snapshot of one `DpnsNameStateFFI` — the DPNS
    /// username-marketplace state of a name tracked for a wallet
    /// identity. Decouples the three C strings from the FFI heap so the
    /// callback can return immediately and Rust can run its free-loop.
    ///
    /// Optionals mirror the FFI's `has_*` flags: `priceCredits == nil`
    /// means "not listed for sale" (never a 0-credit listing), and a nil
    /// timestamp means the document didn't carry one (never the epoch).
    public struct DpnsNameStateSnapshot {
        /// The DPNS `domain` document id, base58. Not a key by itself: a
        /// name traded between two identities has a row for each.
        public let documentIdBase58: String
        /// The wallet identity this row is tracked for, part of its key.
        public let walletIdentityId: Data
        /// Display label, e.g. "Alice".
        public let label: String
        /// Homograph-normalized label, e.g. "a11ce".
        public let normalizedLabel: String
        /// Normalized parent domain — part of the row's uniqueness key.
        public let normalizedParentDomainName: String
        /// Listed price in credits, or nil when not for sale.
        public let priceCredits: UInt64?
        /// 0 = owned, 1 = sold, 2 = transferred.
        public let statusRaw: Int16
        /// Buyer / recipient of a departed name, base58. Nil while owned
        /// or when the counterparty could not be resolved.
        public let counterpartyIdBase58: String?
        /// Domain document `$createdAt` in Unix ms, or nil when absent.
        public let createdAtMs: UInt64?
        /// Domain document `$updatedAt` in Unix ms, or nil when absent.
        public let updatedAtMs: UInt64?
        /// Domain document `$transferredAt` in Unix ms, or nil when absent.
        public let transferredAtMs: UInt64?
        /// Unix ms of the pass that wrote this row.
        public let lastSyncedAtMs: UInt64
    }

    /// Load all cached platform-address balances for a wallet. Tuple
    /// shape matches the Rust-side `AddressBalanceEntryFFI` layout so
    /// the load-wallet-list path can re-seed the provider on startup
    /// without a full rescan.
    public func loadCachedBalances(walletId: Data) -> [(UInt8, [UInt8], UInt64, UInt32, UInt32, UInt32, UInt64)] {
        onQueue { loadCachedBalancesOnQueue(walletId: walletId) }
    }

    /// Implementation for `loadCachedBalances` that assumes it is
    /// already running on `serialQueue`. Lets internal on-queue
    /// callers (`loadWalletList`) reuse the body without recursing
    /// through `onQueue`, which would deadlock.
    private func loadCachedBalancesOnQueue(walletId: Data) -> [(UInt8, [UInt8], UInt64, UInt32, UInt32, UInt32, UInt64)] {
        let descriptor = FetchDescriptor<PersistentPlatformAddress>(
            predicate: PersistentPlatformAddress.predicate(walletId: walletId)
        )

        guard let records = try? backgroundContext.fetch(descriptor) else {
            return []
        }

        return records.map { record in
            (
                record.addressType,
                Array(record.addressHash),
                record.balance,
                record.nonce,
                record.accountIndex,
                record.addressIndex,
                record.lastSeenHeight
            )
        }
    }

    // MARK: - Sync State

    /// Upsert the wallet's address sync position into SwiftData, as given:
    /// Rust rewinds it to zero for a resync.
    ///
    /// Each wallet has its own, because Rust scans each wallet on its own.
    /// Earlier versions kept one per network, where a wallet's pass moved
    /// the others past blocks they had not scanned. That row is dropped,
    /// so each wallet scans its addresses in full once.
    ///
    /// Throws when a row cannot be read, rather than leave the position out
    /// of a round that Rust takes for stored.
    func persistSyncState(
        walletId: Data,
        syncHeight: UInt64,
        syncTimestamp: UInt64,
        lastKnownRecentBlock: UInt64
    ) throws {
        try onQueue {
            guard let network = try walletNetworkChecked(walletId: walletId) else {
                return
            }
            if let legacy = try syncStateRow(key: legacySyncStateKey(for: network)) {
                backgroundContext.delete(legacy)
            }

            if let existing = try syncStateRow(key: walletId) {
                existing.network = network
                existing.syncHeight = syncHeight
                existing.syncTimestamp = syncTimestamp
                existing.lastKnownRecentBlock = lastKnownRecentBlock
                existing.lastUpdated = Date()
            } else {
                let record = PersistentPlatformAddressesSyncState(
                    walletId: walletId,
                    network: network,
                    syncHeight: syncHeight,
                    syncTimestamp: syncTimestamp,
                    lastKnownRecentBlock: lastKnownRecentBlock
                )
                backgroundContext.insert(record)
            }
            // No save() — bracketed by changesetBegin/End from the
            // Rust store() round.
        }
    }

    /// Load a wallet's cached address sync position.
    public func loadCachedSyncState(walletId: Data) -> (syncHeight: UInt64, syncTimestamp: UInt64, lastKnownRecentBlock: UInt64)? {
        onQueue { loadCachedSyncStateOnQueue(walletId: walletId) }
    }

    /// `loadCachedSyncState` for a caller already on `serialQueue`, where
    /// `onQueue` would deadlock.
    private func loadCachedSyncStateOnQueue(walletId: Data) -> (syncHeight: UInt64, syncTimestamp: UInt64, lastKnownRecentBlock: UInt64)? {
        (try? syncStateRow(key: walletId)).map { ($0.syncHeight, $0.syncTimestamp, $0.lastKnownRecentBlock) }
    }

    private func syncStateRow(key: Data) throws -> PersistentPlatformAddressesSyncState? {
        let descriptor = FetchDescriptor<PersistentPlatformAddressesSyncState>(
            predicate: #Predicate { $0.walletId == key }
        )
        return try modelFetcher.fetch(descriptor, in: backgroundContext).first
    }

    // MARK: - Wallet Changeset (transactions, utxos, accounts, balance, chain)

    /// Outcome of the wallet gate every round callback carrying a watermark
    /// or subtractive write starts with (`persistWalletChangeset`,
    /// `persistWalletChangesetChainLockHeight`, `persistWalletChangesetSweeps`).
    private enum RoundWalletLookup {
        case found(PersistentWallet)
        /// A stale post-deletion callback: there is nothing left to write
        /// to, and that is not a failure.
        case absent
        /// The fetch threw. Reporting success would let Rust discard a sweep
        /// — or advance a watermark past one — that never landed, so the
        /// caller fails the round.
        case failed
    }

    /// The shared wallet-lookup preamble: one place decides how a thrown
    /// fetch and a missing row differ, and logs the former with the
    /// callback that hit it.
    private func roundWalletLookup(walletId: Data, callback: String) -> RoundWalletLookup {
        do {
            guard let wallet = try fetchWalletRecord(walletId: walletId) else { return .absent }
            return .found(wallet)
        } catch {
            SDKLogger.event(
                "persistence_round_wallet_lookup_failed",
                category: .persistence,
                severity: .error,
                fields: [
                    "callback": .publicText(callback),
                    "wallet_reference": .reference(walletId),
                ],
                error: error
            )
            return .failed
        }
    }

    /// Apply a full `WalletChangeSetFFI` to SwiftData.
    ///
    /// Called from the Rust persister when an SPV round produces core-
    /// wallet state changes. Upserts PersistentAccount / Transaction /
    /// Utxo records so views observing via `@Query` update automatically.
    ///
    /// Returns `false` when the round could not be applied, which the C shim
    /// forwards to Rust so `store()` rolls the round back instead of treating
    /// it as durable. Only a failed wallet lookup reports it here: the rows
    /// this method upserts, marks spent or deletes (drained pending inputs)
    /// have no failure path of their own. The round's sweep removals arrive
    /// through `persistWalletChangesetSweeps` below, which has one.
    @discardableResult
    func persistWalletChangeset(
        walletId: Data,
        changeset: UnsafePointer<WalletChangeSetFFI>
    ) -> Bool {
        onQueue {
            let wallet: PersistentWallet
            switch roundWalletLookup(walletId: walletId, callback: "wallet_changeset") {
            case .failed: return false
            case .absent: return true
            case .found(let row): wallet = row
            }
            let cs = changeset.pointee

            // Chain update. A synced-height write advances one half of the
            // tombstone finality boundary, so the round's collector (see
            // `endChangeset`) is armed.
            if cs.has_chain {
                if cs.chain.has_synced_height {
                    wallet.syncedHeight = cs.chain.synced_height
                    roundAdvancedFinalityBoundary = true
                }
                wallet.lastUpdated = Date()
            }

            // Persisted `last_applied_chain_lock` — bincode bytes
            // from the FFI carry the wallet's
            // `WalletMetadata::last_applied_chain_lock` snapshot for
            // restart roundtrip. Stored as opaque `Data` (decoded on
            // the Rust load side); SPV persists its own
            // `best_chainlock` independently so this column is the
            // wallet-side mirror, not a duplicate of SPV state.
            // Pre-feature rows / wallets that have never observed a
            // ChainLock carry `null` from Rust and stay `nil` here.
            // The NUMERIC height arrives separately, through
            // `persistWalletChangesetChainLockHeight` — these bytes are
            // opaque here and prove nothing about how far finality
            // reaches.
            if cs.last_applied_chain_lock_bytes_len > 0,
               let clPtr = cs.last_applied_chain_lock_bytes {
                let bytes = Data(
                    bytes: clPtr,
                    count: Int(cs.last_applied_chain_lock_bytes_len)
                )
                wallet.lastAppliedChainLockBytes = bytes
                wallet.lastUpdated = Date()
            }

            // Balance delta — Rust still emits per-round deltas, but the
            // PersistentWallet `balance*` fields they used to update were
            // removed (canonical source is now the in-memory account
            // totals via `walletManager.accountBalances(for:)`). Bump the
            // updated timestamp so the row reflects the persistence round
            // and discard the payload itself.
            if cs.has_balance {
                wallet.lastUpdated = Date()
            }

            // Per-account: transactions, UTXOs, pool state.
            if cs.accounts_count > 0, let accountsPtr = cs.accounts {
                for i in 0..<Int(cs.accounts_count) {
                    let acc = accountsPtr[i]
                    applyAccountChangeset(walletRecord: wallet, acc: acc)
                }
            }

            // Swept transactions no longer ride this struct: they arrive
            // through `persistWalletChangesetSweeps(walletId:sweeps:count:)`
            // below, fired by Rust after this callback (and after the
            // chainlock-height slot) in the same round. The struct crosses
            // the C ABI by bare pointer, so a field appended to it cannot be
            // proven present to a consumer built after a producer — the
            // extension callback's negotiated `struct_size` is what carries
            // that proof instead.

            // No save() — bracketed by changesetBegin/End.
            return true
        }
    }

    /// Delete this wallet's swept tombstones whose winner-height stamp the
    /// finality boundary has reached: `winnerMinedHeight <= boundary`, with
    /// `boundary = min(chainlockHeight, syncedHeight)` read off the STORED
    /// wallet row — upstream key-wallet's `prune_finalized_observed_spends`
    /// condition over applied chainlocks, and the SQLite store's
    /// `collect_finalized_tombstones`. No observation-age margin: the stamp
    /// IS the winner's own mined height, carried on the sweep event, so
    /// nothing here guesses when the winner mined. Rows with no stamp are
    /// never collected: a mempool-context sweep (IS-locked winner, unmined)
    /// deliberately writes its tombstone unstamped, because such a winner
    /// has no mining deadline and no watermark can prove its inputs'
    /// funding delivered-or-never — an unstamped row is a live hold,
    /// resolved only by the funding TXO draining it, a later block-context
    /// sweep stamping it, or a release deleting it. See the property doc on
    /// `PersistentPendingInput.winnerMinedHeight`.
    ///
    /// Runs ONCE per round, from `endChangeset`, after every account slice
    /// and after the sweeps — the same position as the reference store's
    /// collector. Running it earlier in the round was a funds bug: the
    /// changeset callback wrote `syncedHeight` and collected BEFORE the
    /// same round's `utxos_added`, so a funding output that should have
    /// drained its tombstone into a durable `supersededByTxid` hold found
    /// the tombstone already gone and landed unspent. `syncedHeight == 0`
    /// or a missing numeric chainlock height means one half of the
    /// boundary is unknown — nothing can be proven final, and nothing is
    /// collected.
    ///
    /// Housekeeping, not correctness: a pass that cannot run self-heals on
    /// the next boundary-carrying round, so a fetch failure logs and
    /// returns instead of failing the round the way the sweep path must.
    private func collectFinalizedSweptTombstones(walletId: Data) {
        guard let wallet = findWalletRecord(walletId: walletId),
              wallet.syncedHeight > 0,
              let chainLockHeight = wallet.lastAppliedChainLockHeight
        else { return }
        let boundary = min(chainLockHeight, wallet.syncedHeight)
        let tombstones: [PersistentPendingInput]
        do {
            tombstones = try fetchSweptTombstones(walletId: walletId)
        } catch {
            SDKLogger.event(
                "persistence_tombstone_collection_failed",
                category: .persistence,
                severity: .warning,
                fields: ["wallet_reference": .reference(walletId)],
                error: error
            )
            return
        }
        for tombstone in tombstones {
            // A nil stamp is deliberately NOT back-filled. The unmined
            // InstantSend sweep path produces one on purpose (the writer
            // maps a missing winner height to nil), so these rows are live
            // holds, not stragglers: they must stay outside this height
            // collector until the funding materialises, a later
            // block-context sweep stamps them, or an authoritative release
            // deletes them. Stamping one here would convert "no proof of
            // finality" into a fabricated horizon.
            guard let stamp = tombstone.winnerMinedHeight, stamp <= boundary else { continue }
            backgroundContext.delete(tombstone)
        }
    }

    /// The live swept tombstones — `isSweptTombstone == true` — of one
    /// wallet, for the collector.
    ///
    /// The predicate selects tombstones only, so ordinary pending rows —
    /// one per foreign input of every incoming payment, never pruned — are
    /// never materialised; the `[walletId, isSweptTombstone]` index on the
    /// model serves the store half. Pending changes stay ON so a row
    /// tombstoned earlier in this round (staged, unsaved) is found with its
    /// live values: the in-memory half of the fetch evaluates the predicate
    /// over this round's pending `PersistentPendingInput` objects only, and
    /// a pending-changes fetch never refreshes an object away from its
    /// staged state (see `roundIndex`).
    private func fetchSweptTombstones(walletId: Data) throws -> [PersistentPendingInput] {
        var descriptor = FetchDescriptor<PersistentPendingInput>(
            predicate: #Predicate { $0.walletId == walletId && $0.isSweptTombstone == true }
        )
        descriptor.includePendingChanges = true
        return try backgroundContext.fetch(descriptor).filter { !$0.isDeleted }
    }

    /// `walletId`'s live pending rows no transaction's row reaches: its
    /// tombstones and detached claims. They are found by `spendingTxid` alone.
    /// Pending changes stay on, as in `fetchSweptTombstones`.
    private func fetchUnlinkedPendingInputs(walletId: Data) throws -> [PersistentPendingInput] {
        var descriptor = FetchDescriptor<PersistentPendingInput>(
            predicate: #Predicate { $0.walletId == walletId && $0.spendingTransaction == nil }
        )
        descriptor.includePendingChanges = true
        return try modelFetcher.fetch(descriptor, in: backgroundContext).filter { !$0.isDeleted }
    }

    /// Whether `pending` is a claim another wallet's sweep left when it deleted
    /// the row of the transaction it names. Every claim is written with its
    /// link, and nothing else takes it off. The own sweep of its wallet finds it
    /// by `spendingTxid` and holds or frees the coin. Until then it says nothing
    /// about the coin, which can be there beside it, not even once the store has
    /// the transaction again.
    ///
    /// The wallet need not have recorded the transaction, and one loaded again
    /// may not know it any more. Then the claim stays, with no more to say.
    /// There is at most one per coin, wallet and swept transaction, and the
    /// wallet's next record of a spender takes the ones on its coin, as does a
    /// fork that hands the coin back.
    private static func isDetached(_ pending: PersistentPendingInput) -> Bool {
        !pending.isSweptTombstone && pending.spendingTransaction == nil
    }

    /// Extension entry for the round's NUMERIC chainlock height — the
    /// same watermark whose bincode blob rides
    /// `WalletChangeSetFFI.last_applied_chain_lock_bytes` (still stored,
    /// for the Rust-side metadata roundtrip), delivered separately because
    /// that blob is opaque here and the tombstone collection boundary
    /// needs the number. Fired inside the round's begin/end bracket, after
    /// the changeset callback and before the sweeps, on every round whose
    /// changeset carries a chainlock.
    ///
    /// Stores monotonic-max (chain locks only move forward; a late or
    /// re-emitted lower height must not walk the boundary backwards). A
    /// height that actually advanced arms the round's collector — see
    /// `endChangeset` — which then runs with the completed boundary
    /// `min(chainlockHeight, syncedHeight)`. Same fail-the-round contract
    /// as every per-kind callback: a throwing wallet lookup returns `false`
    /// so Rust does not treat the round as durable.
    @discardableResult
    func persistWalletChangesetChainLockHeight(
        walletId: Data,
        height: UInt32
    ) -> Bool {
        onQueue {
            let wallet: PersistentWallet
            switch roundWalletLookup(walletId: walletId, callback: "wallet_changeset_chain_lock_height") {
            case .failed: return false
            case .absent: return true
            case .found(let row): wallet = row
            }

            let effective = max(wallet.lastAppliedChainLockHeight ?? 0, height)
            if wallet.lastAppliedChainLockHeight != effective {
                wallet.lastAppliedChainLockHeight = effective
                wallet.lastUpdated = Date()
                roundAdvancedFinalityBoundary = true
            }

            // No save() — bracketed by changesetBegin/End.
            return true
        }
    }

    /// Remember the InstantSend locks a round brings, on this wallet's coins of
    /// each transaction. A locked transaction whose block a fork drops is mined
    /// again, and after a restart only the store can say so.
    ///
    /// The transaction's own context stays: a mined one keeps its block. One
    /// that left this wallet no coin has nowhere to keep its lock, so a fork the
    /// wallet names nothing of removes it.
    func persistWalletChangesetInstantLocks(walletId: Data, txids: [Data]) throws {
        try onQueue {
            guard try fetchWalletRecord(walletId: walletId) != nil else { return }
            for txid in txids {
                let row = try fetchTransactionRow(txid: txid, prefetching: [\.outputs])
                for coin in row?.outputs ?? []
                where Self.resolvedWalletId(of: coin) == walletId && !coin.isInstantLocked {
                    // Before it is written, as any row a relationship hands over
                    // (see `roundIndex`).
                    roundIndex?.txosByOutpoint[coin.outpoint] = coin
                    coin.isInstantLocked = true
                    coin.lastUpdated = Date()
                }
            }
        }
    }

    /// Replace the wallet's DashPay backfill record with the one Rust sent
    /// through the extension's `on_persist_wallet_dashpay_backfill_fn`. Fired
    /// inside the round's begin/end bracket, after the changeset callback, so
    /// the record and the `syncedHeight` the round lowers sit on one row and
    /// commit or roll back together.
    ///
    /// Always a whole replace, never a merge. An empty record is stored like
    /// any other: it is how Rust clears coverage this store still holds, and
    /// keeping the old one would let a later load skip a scan the wallet needs.
    ///
    /// Throws to fail the round. A call outside a round throws too: its write
    /// would wait in the context and commit with an unrelated save. A wallet
    /// with no row (a stale callback after its deletion) is not a failure.
    func persistWalletDashPayBackfill(
        walletId: Data, floor: UInt32, rewoundFrom: UInt32, covered: Data
    ) throws {
        try onQueue {
            guard inChangeset else {
                throw PlatformWalletError.walletOperation("The DashPay backfill record requires a changeset")
            }
            switch roundWalletLookup(walletId: walletId, callback: "wallet_dashpay_backfill") {
            case .failed:
                throw PlatformWalletError.walletOperation("Could not read the wallet of the DashPay backfill record")
            case .absent: return
            case .found(let wallet):
                wallet.dashpayBackfillFloor = floor
                wallet.dashpayBackfillRewoundFrom = rewoundFrom
                wallet.dashpayBackfillCovered = covered
                wallet.lastUpdated = Date()
            }
            // No save(): bracketed by changesetBegin/End.
        }
    }

    /// Per-round state the sweep phase threads through its helpers: the
    /// round-wide swept set and a memo of decoded input sets, so a stored
    /// transaction's bytes are decoded at most once per round.
    private struct SweepRound {
        /// Every txid swept by ANY batch of this round — the co-swept
        /// predicate (an input funded by a transaction that is itself
        /// swept this round is a dead parent's output: deleted, never
        /// tombstoned or released) and the release veto's "not swept this
        /// round" clause are both evaluated against the whole round, not
        /// the batch at hand: upstream's descendant closure sweeps parent
        /// and child together, but not necessarily in one batch.
        let sweptTxids: Set<Data>
        /// `txid → input outpoints`, `nil` for a row whose bytes do not
        /// decode. Filled lazily by `decodedInputOutpoints(of:)`.
        var decodedInputs: [Data: [Data]?] = [:]
    }

    /// Apply a round's sweep batches — the one subtractive part of the
    /// changeset path, delivered through the size-negotiated
    /// `PersistenceCallbacksExtension` slot rather than as a field on
    /// `WalletChangeSetFFI` (see `persistWalletChangeset` for why). Rust
    /// fires this after that callback (and after the chainlock-height
    /// slot) within the same begin/end round, so a wallet-relevant winner
    /// riding in the round has its claim on the shared inputs already
    /// recorded when the removal here decides which links point at a dead
    /// transaction.
    ///
    /// Returns `false` to fail the round, same contract as
    /// `persistWalletChangeset`: a deletion that silently didn't happen
    /// would have Rust clear the sweep while the dead row survives to be
    /// replayed at the next load.
    @discardableResult
    /// Stage the round's credit verdicts (see `roundUtxoCreditVerdicts`).
    /// Fired by Rust inside the begin/end bracket BEFORE the changeset
    /// callback, only on rounds that carry at least one verdict. Nothing is
    /// written here — the verdicts are applied by `upsertUtxo` when the
    /// round's `utxos_added` entries arrive, and a verdict for an outpoint
    /// no entry names is simply dropped with the round.
    func persistWalletChangesetUtxoVerdicts(
        walletId: Data,
        verdicts: UnsafePointer<UtxoCreditVerdictFFI>?,
        count: UInt
    ) -> Bool {
        onQueue {
            switch roundWalletLookup(walletId: walletId, callback: "wallet_changeset_utxo_verdicts") {
            case .failed: return false
            case .absent: return true
            case .found: break
            }
            guard count > 0, let verdictsPtr = verdicts else { return true }
            for i in 0..<Int(count) {
                let entry = verdictsPtr[i]
                let outpoint = PersistentTxo.makeOutpoint(
                    txid: hashData(entry.outpoint.txid),
                    vout: entry.outpoint.vout
                )
                roundUtxoCreditVerdicts[outpoint] = entry
            }
            return true
        }
    }

    func persistWalletChangesetSweeps(
        walletId: Data,
        sweeps: UnsafePointer<SweepBatchFFI>?,
        count: UInt
    ) -> Bool {
        onQueue {
            switch roundWalletLookup(walletId: walletId, callback: "wallet_changeset_sweeps") {
            case .failed: return false
            case .absent: return true
            case .found: break
            }
            guard count > 0, let sweepsPtr = sweeps else { return true }

            // The txids this round removes, across every batch — see
            // `SweepRound.sweptTxids`.
            var sweptTxids = Set<Data>()
            for batchIndex in 0..<Int(count) {
                let batch = sweepsPtr[batchIndex]
                guard batch.txids_count > 0, let txidsPtr = batch.txids else { continue }
                for i in 0..<Int(batch.txids_count) {
                    sweptTxids.insert(hashData(txidsPtr[i]))
                }
            }
            var round = SweepRound(sweptTxids: sweptTxids)

            // This wallet's tombstones and detached claims, fetched ONCE per
            // round and grouped by the `spendingTxid` each loser is looked up
            // under: the chained-sweep continuation, and what another
            // wallet's sweep left of a loser (see `applySweptTransaction`).
            // Re-keyed in memory as the batches run: `applySweptTransaction`
            // hands back the rows it left, and a later batch finds them under
            // the txid they name without a second fetch.
            //
            // Their outpoints are primed into the round index
            // first: the sweep mutates these rows by scalar (a re-point is
            // an attribute write no keyed lookup observes), and a later
            // outpoint-keyed `pendingInputRows` store fetch for the same
            // key would otherwise refresh the re-point away (see
            // `roundIndex`).
            var unlinkedBySpender: [Data: [PersistentPendingInput]] = [:]
            do {
                let unlinked = try fetchUnlinkedPendingInputs(walletId: walletId)
                try primePendingInputIndex(outpoints: Set(unlinked.map(\.outpoint)))
                for pending in unlinked {
                    unlinkedBySpender[pending.spendingTxid, default: []].append(pending)
                }
            } catch {
                logSweepFailure(walletId: walletId, reason: "tombstone_scan_failed", error: error)
                return false
            }

            // One batch at a time, in order. A later sweep can keep a
            // coin spent that an earlier one freed — each batch is only
            // true of the wallet it saw — so folding them together lets
            // the first answer outlive the last one that still holds.
            for batchIndex in 0..<Int(count) {
                let batch = sweepsPtr[batchIndex]

                // The coins this batch freed, as the 36-byte keys the
                // TXO rows are stored under.
                var released = Set<Data>()
                if batch.released_outpoints_count > 0,
                   let releasedPtr = batch.released_outpoints {
                    for i in 0..<Int(batch.released_outpoints_count) {
                        let outpoint = releasedPtr[i]
                        released.insert(
                            PersistentTxo.makeOutpoint(txid: hashData(outpoint.txid), vout: outpoint.vout)
                        )
                    }
                }

                let supersededBy = hashData(batch.superseded_by)

                // The winner's finality context, carried on the batch
                // itself: `nil` means the winner is InstantSend-locked and
                // NOT yet mined (upstream's only other sweep trigger). It
                // keys a tombstone's LIFETIME, never its existence — every
                // non-released input keeps a durable claim in either
                // context. A present height is the winner's OWN mined
                // block, the stamp that makes the hold collectible at the
                // chainlock finality boundary; `nil` leaves the SAME hold
                // unstamped, which no collector may remove — an IS-locked
                // winner has no mining deadline, so an unstamped hold
                // resolves only through proof: the funding TXO drains it,
                // a later block-context sweep re-stamps it, or a release
                // deletes it.
                let winnerMinedHeight: UInt32? =
                    batch.has_winner_mined_height ? batch.winner_mined_height : nil

                // Any read that fails fails the round, rather than report a
                // deletion that did not happen or miss a claim: Rust would
                // clear the sweep and the dead row would be replayed at the
                // next load.
                var failing: Data?
                do {
                    if batch.txids_count > 0, let txidsPtr = batch.txids {
                        for i in 0..<Int(batch.txids_count) {
                            let txid = hashData(txidsPtr[i])
                            failing = txid
                            let left = try applySweptTransaction(
                                walletId: walletId,
                                loserTxid: txid,
                                supersededBy: supersededBy,
                                released: released,
                                row: fetchTransactionRow(
                                    txid: txid,
                                    prefetching: [\.outputs, \.inputs, \.pendingInputs]
                                ),
                                unlinked: unlinkedBySpender.removeValue(forKey: txid) ?? [],
                                winnerMinedHeight: winnerMinedHeight,
                                round: &round
                            )
                            unlinkedBySpender[supersededBy, default: []].append(contentsOf: left)
                        }
                    }
                    failing = nil
                    try releaseByOutpoint(walletId: walletId, released: released, round: &round)
                } catch {
                    logSweepFailure(
                        walletId: walletId, reason: "sweep_read_failed", txid: failing, error: error
                    )
                    return false
                }
            }

            // No save() — bracketed by changesetBegin/End.
            return true
        }
    }

    /// The one structured event a failed sweep round leaves behind, so a
    /// round Rust rolls back because a sweep fetch threw is correlatable —
    /// `endChangeset`'s `persistence_changeset_rolled_back` carries the
    /// wallet, this carries the cause.
    private func logSweepFailure(
        walletId: Data,
        reason: String,
        txid: Data? = nil,
        error: Error
    ) {
        var fields: [String: SDKLogValue] = [
            "reason": .publicText(reason),
            "wallet_reference": .reference(walletId),
        ]
        if let txid {
            fields["txid"] = .reference(txid)
        }
        SDKLogger.event(
            "persistence_sweep_failed",
            category: .persistence,
            severity: .error,
            fields: fields,
            error: error
        )
    }

    /// Remove the mirror of a transaction the wallet swept and settle the
    /// coins it claimed to spend.
    ///
    /// A swept transaction was a recorded spend that `supersededBy` provably
    /// beat to one of its inputs, so it can never confirm; Rust has already
    /// dropped it. Keeping the row would hand it back at the next load and
    /// re-create a balance the wallet has already corrected — this is the
    /// only removal the changeset path performs.
    ///
    /// **The hold is keyed by outpoint, not by link.** The loser's input
    /// outpoints are decoded from its stored transaction bytes, and each
    /// one is settled by key — `fetchTxoRow` / `pendingInputRows` — rather
    /// than by walking `row.inputs`: a link the loser once held can already
    /// have moved to the winner (recorded earlier in this very round) or to
    /// any other surviving spender, and a link that is not the loser's is
    /// never detached. Only a row whose bytes do not decode (a stub whose
    /// record never arrived) falls back to the relationship-reachable
    /// inputs, which is all such a row can name.
    ///
    /// **A sweep changes the coins and claims of its own wallet only, and leaves
    /// every other wallet whose coin the loser spends a claim that names the
    /// loser.** `store()` commits once per wallet, independently, and a
    /// `PersistentTransaction` row is shared across wallets, so the FIRST
    /// callback that sees the sweep deletes the row for all of them. Another
    /// wallet's own sweep names the loser and not the coin, and the winner need
    /// not have a record in that wallet. So its claims outlive the row
    /// (`isDetached`), and a coin that is there gets one, whether or not that
    /// wallet recorded the loser: a load offers it the unconfirmed spenders of
    /// its coins, whoever recorded them. Nothing else of that wallet changes,
    /// whatever the winner is. Its own callback (earlier, later, or never) finds
    /// no row, settles its claims by the loser's txid, and applies its releases
    /// by outpoint through `releaseByOutpoint`.
    ///
    /// One thing is not kept: the loser's outputs go for every wallet, with the
    /// row. A wallet that still has the loser in a block a fork replaced, and
    /// whose block wins in the end, misses them until a rescan.
    ///
    /// Per input, not funded by a transaction this round also sweeps:
    /// - TXO row present → `isSpent = true`, `supersededByTxid = winner`
    ///   (SQLite's `spent_in_txid`, mirrored: the attribution of a hold
    ///   whose winner may have no row here, what keeps `isSpent` up on the
    ///   record and spend-emit channels, and a claimant the release veto
    ///   checks). The spender link is detached ONLY if it points at the
    ///   loser. A released input of this wallet's
    ///   is instead freed — `isSpent`, the stamp and (once unlinked) the
    ///   vin index cleared — unless the release is vetoed (see
    ///   `releaseIsVetoed`), in which case the coin stays spent under the
    ///   claim that vetoed it.
    /// - No TXO row → every pending row on the outpoint that names the
    ///   loser becomes a tombstone (link dropped, `spendingTxid = winner`,
    ///   `isSweptTombstone`, stamped with the batch's winner height when it
    ///   has one, otherwise keeping the stamp it had). One tombstone per
    ///   wallet per outpoint; duplicates are deleted. A released pending
    ///   row of this wallet's is deleted outright — never a released
    ///   tombstone. If the loser's claim on a held input has no pending row
    ///   for this wallet at all, the tombstone is created.
    /// An input funded by a co-swept transaction is a dead parent's output
    /// — nobody's coin, never in `released`: its TXO row and this wallet's
    /// pending rows for the loser on it are deleted, the mobile mirror of the
    /// SQLite co-swept DELETE (a tombstone there would wedge the parent's
    /// chainlocked reinstatement, and assuming the parent's own pass
    /// deleted the row fails when the parent's record was lost). Another
    /// wallet's claims stay there too.
    ///
    /// The tombstone is written for EVERY sweep context; only the stamp
    /// differs. A BLOCK-CONTEXT sweep (`winnerMinedHeight` non-nil) stamps
    /// the winner's own mined height — the projection of key-wallet's
    /// `observed_spent_outpoints` — and `collectFinalizedSweptTombstones`
    /// evicts the row once the finality boundary reaches it. A
    /// mempool-context sweep (`winnerMinedHeight` nil — the winner is
    /// IS-locked and not yet mined) writes the SAME tombstone UNSTAMPED,
    /// which the collector never touches. The in-memory model an unstamped
    /// tombstone mirrors is the account's `spent_outpoints`: upstream's
    /// `drop_conflicted_transactions` deletes the loser and RETAINS the
    /// winner's shared inputs there — under DIP-10 the IS lock alone
    /// settles them — but that set is rebuilt from live records on load,
    /// and after the sweep neither the deleted loser nor a (possibly
    /// wallet-irrelevant) winner leaves a record to rebuild it from. The
    /// tombstone is the hold's only durable carrier; dropping it lets a
    /// post-restart funding delivery credit a coin the network has
    /// provably consumed. Nothing may collect an unstamped tombstone: an
    /// IS-locked winner has no mining deadline (and the funding tx of an
    /// input it spends may itself be IS-locked and unmined), so no
    /// watermark proves the funding delivered-or-never. It resolves only
    /// through proof — the funding TXO drains it, a later block-context
    /// sweep re-stamps it into the collectible set, or a release deletes
    /// it. The permanent residue is foreign inputs of IS-context sweeps (a
    /// swept INCOMING payment reaches this loop too, and ownership cannot
    /// gate it — nothing anywhere can prove an input foreign,
    /// dashpay/rust-dashcore#968), bounded by attack cost rather than
    /// collection: masternodes lock first-seen, so every such row needs a
    /// conflicting payment delivered straight to this wallet while
    /// withheld from the network, plus a fee-paying IS-locked double-spend.
    ///
    /// A detached claim beside its coin has done its work once the coin is
    /// stamped or freed, and is deleted.
    ///
    /// A tombstoned row can itself need to move again: `supersededBy` is
    /// only this round's winner, and nothing stops it from losing a later
    /// round to a further winner while its own funding TXO is still
    /// unresolved. Such a row is no longer linked to anything, so it is
    /// found by the scalar `spendingTxid` it was re-pointed to — the
    /// caller's once-per-round scan hands them over as `unlinked`,
    /// and carried the rest of the chain: deleted if this round finally
    /// frees its outpoint, re-pointed at the new winner if not. The stamp
    /// moves ONLY when this sweep has a block context; a mempool-context
    /// re-point keeps the existing stamp untouched (upstream never retracts
    /// a block-context observed-spend entry for an unconfirmed conflict,
    /// and collection at the retained height stays sound — the funding
    /// output of a spent outpoint is mined at or below the height of ANY
    /// block-context spender of it). Runs even with `row` nil: sweeps are
    /// idempotent and can name a transaction this store never had, or one
    /// another wallet's callback already deleted, and the tombstones are
    /// still findable either way.
    ///
    /// Returns the tombstones it leaves this wallet, so the caller can re-key its
    /// per-round map without another fetch.
    private func applySweptTransaction(
        walletId: Data,
        loserTxid: Data,
        supersededBy: Data,
        released: Set<Data>,
        row: PersistentTransaction?,
        unlinked: [PersistentPendingInput],
        winnerMinedHeight: UInt32?,
        round: inout SweepRound
    ) throws -> [PersistentPendingInput] {
        var left: [PersistentPendingInput] = []
        var settled = Set<Data>()

        if let row {
            for output in row.outputs {
                backgroundContext.delete(output)
            }

            let inputs: [(outpoint: Data, inputIndex: UInt32)]
            if let decoded = decodedInputOutpoints(of: row, round: &round) {
                inputs = decoded.enumerated().map { (outpoint: $1, inputIndex: UInt32($0)) }
            } else {
                // No decodable body: the relationship-reachable inputs are
                // all this row can name. Logged, because a hold keyed by
                // link can miss a coin the loser claimed whose link had
                // already moved on.
                SDKLogger.event(
                    "persistence_sweep_loser_undecodable",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "txid": .reference(loserTxid),
                        "wallet_reference": .reference(walletId),
                    ]
                )
                var seen = Set<Data>()
                var fallback: [(outpoint: Data, inputIndex: UInt32)] = []
                for txo in row.inputs where seen.insert(txo.outpoint).inserted {
                    fallback.append((txo.outpoint, txo.spendingInputIndex ?? 0))
                }
                for pending in row.pendingInputs where seen.insert(pending.outpoint).inserted {
                    fallback.append((pending.outpoint, pending.inputIndex))
                }
                inputs = fallback
            }

            for input in inputs where settled.insert(input.outpoint).inserted {
                left.append(contentsOf: try settleSweptInput(
                    outpoint: input.outpoint,
                    inputIndex: input.inputIndex,
                    walletId: walletId,
                    loserTxid: loserTxid,
                    supersededBy: supersededBy,
                    released: released,
                    winnerMinedHeight: winnerMinedHeight,
                    createTombstone: true,
                    round: &round
                ))
            }

            // Hold before delete: every claim on the loser's inputs is by now
            // carried by a stamp or a row without a link, so the cascade on
            // `pendingInputs` and the nullify on `inputs` only clear links.
            backgroundContext.delete(row)
        }

        // Chained-sweep continuation. What names the loser on an outpoint the
        // loop above settled got its verdict there. Left are tombstones on
        // outpoints the loser's stored inputs do not name (a claim an earlier
        // sweep held for a survivor other than the winner). When `row` is nil,
        // every tombstone and detached claim is left.
        for pending in unlinked
        where !pending.isDeleted && settled.insert(pending.outpoint).inserted {
            left.append(contentsOf: try settleSweptInput(
                outpoint: pending.outpoint,
                inputIndex: pending.inputIndex,
                walletId: walletId,
                loserTxid: loserTxid,
                supersededBy: supersededBy,
                released: released,
                winnerMinedHeight: winnerMinedHeight,
                createTombstone: false,
                round: &round
            ))
        }
        return left
    }

    /// Settle one input outpoint of a swept loser — the per-input rule
    /// `applySweptTransaction` documents. `createTombstone` is true when
    /// the outpoint comes from the loser's stored inputs (a held input with
    /// no row of this wallet's gets one), false for the chained
    /// continuation, where the existing row is the claim.
    private func settleSweptInput(
        outpoint: Data,
        inputIndex: UInt32,
        walletId: Data,
        loserTxid: Data,
        supersededBy: Data,
        released: Set<Data>,
        winnerMinedHeight: UInt32?,
        createTombstone: Bool,
        round: inout SweepRound
    ) throws -> [PersistentPendingInput] {
        let txo = try fetchTxoRowChecked(outpoint: outpoint)
        let pendingRows = try pendingInputRowsChecked(outpoint: outpoint)
        let claimed = pendingRows.filter { $0.spendingTxid == loserTxid }
        // Another wallet's claims only outlive the loser's row.
        for pending in claimed where pending.walletId != walletId {
            pending.spendingTransaction = nil
        }
        if round.sweptTxids.contains(outpoint.prefix(32)) {
            // A co-swept parent's output: nobody's coin. Another wallet keeps its
            // claim: in its chain the parent can stand and the child lose alone.
            if let txo { backgroundContext.delete(txo) }
            for pending in claimed where pending.walletId == walletId {
                backgroundContext.delete(pending)
            }
            return []
        }

        let releasedHere = released.contains(outpoint)
        // This wallet's verdict on the coin.
        let freed = try releasedHere && !releaseIsVetoed(
            walletId: walletId,
            outpoint: outpoint,
            txo: txo,
            pendingRows: pendingRows,
            round: &round
        )
        let owner = txo.flatMap(Self.resolvedWalletId(of:))
        if let txo {
            if txo.spendingTransaction?.txid == loserTxid {
                txo.spendingTransaction = nil
                txo.spendingInputIndex = nil
            }
            if owner == walletId {
                txo.isSpent = !freed
                if freed {
                    txo.supersededByTxid = nil
                } else if !releasedHere {
                    // Not where a release was vetoed: the surviving claim that
                    // refused it is the attribution.
                    txo.supersededByTxid = supersededBy
                }
            } else if let owner,
                      !claimed.contains(where: { $0.walletId == owner && !$0.isSweptTombstone }) {
                // Not read off the coin's link, which the winner's own record
                // can have moved already.
                let claim = PersistentPendingInput(
                    outpoint: outpoint,
                    inputIndex: inputIndex,
                    spendingTxid: loserTxid,
                    spendingTransaction: nil,
                    walletId: owner
                )
                backgroundContext.insert(claim)
                roundIndex?.pendingInputsByOutpoint[outpoint, default: []].append(claim)
            }
            txo.lastUpdated = Date()
        }

        // The tombstone that carries this wallet's hold. An existing one first:
        // where the wallet holds both an earlier tombstone and an ordinary claim
        // row on the coin, the tombstone survives as the hold. It may carry a
        // block-context stamp a mempool re-point must keep.
        var hold = pendingRows.first {
            $0.isSweptTombstone && $0.spendingTxid == supersededBy && $0.walletId == walletId
        }
        var left: [PersistentPendingInput] = []
        let own = claimed.filter { $0.walletId == walletId }
        for pending in own.filter(\.isSweptTombstone) + own.filter({ !$0.isSweptTombstone }) {
            // Freed, carried by a tombstone already, or a detached claim beside
            // its coin, which has the verdict now.
            if freed || hold != nil || Self.isDetached(pending) && owner == walletId {
                backgroundContext.delete(pending)
                continue
            }
            pending.spendingTransaction = nil
            pending.spendingTxid = supersededBy
            pending.isSweptTombstone = true
            if let winnerMinedHeight {
                pending.winnerMinedHeight = winnerMinedHeight
            }
            hold = pending
            left.append(pending)
        }

        if createTombstone, txo == nil, !freed, hold == nil {
            // Held, unfunded, and no claim row of this wallet's to carry the
            // hold: create it. `inputIndex` is the loser's vin, kept for
            // display only — the drain never copies it onto the winner.
            let tombstone = PersistentPendingInput(
                outpoint: outpoint,
                inputIndex: inputIndex,
                spendingTxid: supersededBy,
                spendingTransaction: nil,
                walletId: walletId
            )
            tombstone.isSweptTombstone = true
            tombstone.winnerMinedHeight = winnerMinedHeight
            backgroundContext.insert(tombstone)
            roundIndex?.pendingInputsByOutpoint[outpoint, default: []].append(tombstone)
            left.append(tombstone)
        }
        return left
    }

    /// Apply a batch's released set by OUTPOINT, after every loser in the
    /// batch has been walked. `applySweptTransaction` reaches a claim only
    /// through the loser's stored inputs, and a claim need not be
    /// reachable that way: the loser's row can be gone (deleted by another
    /// wallet's callback — each wallet's `store()` commits independently —
    /// or lost to a fatal flush), leaving this wallet's hold on the coin
    /// carried by a stamp or a tombstone with nothing to walk. Kotlin's
    /// `releaseByOutpoint` and SQLite's outpoint-matched release pass both
    /// cover exactly this; without it the release is silently dropped and
    /// the coin stays spent forever. Idempotent against the loser loop for
    /// the coins it already freed.
    ///
    /// Only this wallet's rows are touched — a released set is only ever
    /// true of the wallet that computed it — and only when the release is
    /// not vetoed (`releaseIsVetoed`). A released outpoint whose funding
    /// transaction is swept this round is deleted whatever its shape, never
    /// freed: a coin created by a dead transaction cannot be unspent, only
    /// gone, and this pass runs regardless of whether the parent's own
    /// record survived to delete it.
    private func releaseByOutpoint(
        walletId: Data,
        released: Set<Data>,
        round: inout SweepRound
    ) throws {
        for outpoint in released {
            if round.sweptTxids.contains(outpoint.prefix(32)) {
                if let txo = try fetchTxoRowChecked(outpoint: outpoint) {
                    backgroundContext.delete(txo)
                }
                for pending in try pendingInputRowsChecked(outpoint: outpoint)
                where pending.walletId == walletId {
                    backgroundContext.delete(pending)
                }
                continue
            }

            let txo = try fetchTxoRowChecked(outpoint: outpoint)
            let pendingRows = try pendingInputRowsChecked(outpoint: outpoint)
            if try releaseIsVetoed(
                walletId: walletId,
                outpoint: outpoint,
                txo: txo,
                pendingRows: pendingRows,
                round: &round
            ) {
                if let txo, Self.resolvedWalletId(of: txo) == walletId, !txo.isSpent {
                    txo.isSpent = true
                    txo.lastUpdated = Date()
                }
                continue
            }

            if let txo, Self.resolvedWalletId(of: txo) == walletId {
                if let link = txo.spendingTransaction?.txid, round.sweptTxids.contains(link) {
                    txo.spendingTransaction = nil
                    txo.spendingInputIndex = nil
                }
                txo.isSpent = false
                txo.supersededByTxid = nil
                txo.lastUpdated = Date()
            }
            for pending in pendingRows
            where pending.walletId == walletId
                && (pending.isSweptTombstone || round.sweptTxids.contains(pending.spendingTxid)) {
                backgroundContext.delete(pending)
            }
        }
    }

    /// Whether a release of `outpoint` must be refused — the mirror of the
    /// reference store's `surviving_stored_input_claims`.
    ///
    /// Upstream computes `released_outpoints` from its LIVE records, and a
    /// network-final spender it has pruned (a chainlocked record kept as a
    /// bare txid) or lost across a restart is one it can no longer see. A
    /// release naming a coin such a record still claims is upstream
    /// reporting its own amnesia — honouring it hands a provably consumed
    /// coin back as spendable. This store keeps those rows, so the claim is
    /// re-evaluated here: the release is vetoed when a stored transaction
    /// with context at or above InstantSend-locked, not swept in this
    /// round, still claims the coin — through the TXO's spender link or an
    /// ordinary pending row (both written from that transaction's own input
    /// list, so the claim holds by construction), or through the TXO's
    /// `supersededByTxid` stamp or a tombstone's `spendingTxid`, where the
    /// named transaction's stored bytes must actually name the outpoint
    /// among its inputs (a stamp is the winner of a sweep whose LOSER spent
    /// the coin; the winner need not have). A stamp whose transaction has
    /// no stored row (a chained sweep already deleted it) does not veto.
    /// Bare mempool claimants never veto: a mempool row is the one context
    /// that can go stale forever, and letting it refuse an authoritative
    /// release would strand the coin.
    ///
    /// Nor does one that only a block of another wallet's settles (see
    /// `context(of:for:)`).
    ///
    /// Fails closed on a network-final claimant whose bytes do not decode:
    /// this is the last guard against re-crediting a consumed coin.
    private func releaseIsVetoed(
        walletId: Data,
        outpoint: Data,
        txo: PersistentTxo?,
        pendingRows: [PersistentPendingInput],
        round: inout SweepRound
    ) throws -> Bool {
        var linkClaimants: [Data] = []
        var stampClaimants: [Data] = []
        if let txo {
            if let link = txo.spendingTransaction?.txid { linkClaimants.append(link) }
            if let stamp = txo.supersededByTxid { stampClaimants.append(stamp) }
        }
        for pending in pendingRows where !Self.isDetached(pending) {
            if pending.isSweptTombstone {
                stampClaimants.append(pending.spendingTxid)
            } else {
                linkClaimants.append(pending.spendingTxid)
            }
        }
        func survives(_ txid: Data) throws -> PersistentTransaction? {
            guard !round.sweptTxids.contains(txid),
                  let claimant = try fetchTransactionRow(txid: txid, prefetching: []),
                  try context(of: claimant, for: walletId).settled
            else { return nil }
            return claimant
        }
        for txid in linkClaimants where try survives(txid) != nil {
            return true
        }
        for txid in stampClaimants {
            guard let claimant = try survives(txid) else { continue }
            guard let inputs = decodedInputOutpoints(of: claimant, round: &round) else {
                return true
            }
            if inputs.contains(outpoint) { return true }
        }
        return false
    }

    /// The input outpoints of a stored transaction, decoded from its bytes
    /// through the key-wallet FFI decoder and memoised per round. `nil`
    /// when the row carries no decodable body (a stub whose record never
    /// arrived, or corrupt bytes).
    private func decodedInputOutpoints(
        of row: PersistentTransaction,
        round: inout SweepRound
    ) -> [Data]? {
        if let memo = round.decodedInputs[row.txid] {
            return memo
        }
        var result: [Data]? = nil
        if !row.transactionData.isEmpty,
           let decoded = try? TransactionDecoder.decode(
               row.transactionData,
               network: network ?? .testnet
           ) {
            result = decoded.inputs
                .filter { $0.prevTxid.count == 32 }
                .map { PersistentTxo.makeOutpoint(txid: $0.prevTxid, vout: $0.prevVout) }
        }
        round.decodedInputs[row.txid] = result
        return result
    }

    /// Find or create the `PersistentWallet` row for `walletId`.
    /// Used only by `persistWalletMetadata`; every other write path
    /// fetches via `findWalletRecord` and drops on missing so that
    /// stale post-deletion callbacks can't resurrect a wiped wallet.
    private func ensureWalletRecord(walletId: Data) throws -> PersistentWallet {
        let descriptor = FetchDescriptor<PersistentWallet>(
            predicate: walletRecordPredicate(walletId: walletId)
        )
        if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
            return existing
        }
        let record = PersistentWallet(walletId: walletId, network: self.network)
        backgroundContext.insert(record)
        return record
    }

    /// Find the `PersistentWallet` row for `walletId`. Returns `nil`
    /// when no row exists.
    private func findWalletRecord(walletId: Data) -> PersistentWallet? {
        try? fetchWalletRecord(walletId: walletId)
    }

    /// Throwing form of `findWalletRecord`, for callers that must tell a
    /// successful "no such wallet" apart from a failed lookup — anything
    /// carrying a subtractive change, where swallowing the failure would
    /// report a removal durable that never happened.
    private func fetchWalletRecord(walletId: Data) throws -> PersistentWallet? {
        let descriptor = FetchDescriptor<PersistentWallet>(
            predicate: walletRecordPredicate(walletId: walletId)
        )
        return try modelFetcher.fetch(descriptor, in: backgroundContext).first
    }

    /// Match this handler's wallet and, when supplied, its network.
    /// Wallet IDs are network-scoped and globally unique in the current model;
    /// checking the network also rejects stale or mismatched rows. Legacy
    /// `network: nil` handlers retain walletId-only matching.
    private func walletRecordPredicate(walletId: Data) -> Predicate<PersistentWallet> {
        if let network = self.network {
            let networkRaw = network.rawValue
            return #Predicate { $0.walletId == walletId && $0.networkRaw == networkRaw }
        }
        return #Predicate { $0.walletId == walletId }
    }

    /// Look up a `PersistentWallet` to hang on
    /// `PersistentIdentity.wallet`. Non-creating — returns `nil` if
    /// no row exists (an identity may arrive before its owning
    /// wallet row under weird restore orderings) or if the caller
    /// passed `nil`. Kept separate from `ensureWalletRecord` so a
    /// stray identity upsert never creates a placeholder wallet.
    private func fetchWalletForLink(walletId: Data?) throws -> PersistentWallet? {
        guard let walletId else { return nil }
        let descriptor = FetchDescriptor<PersistentWallet>(
            predicate: walletRecordPredicate(walletId: walletId)
        )
        return try modelFetcher.fetch(descriptor, in: backgroundContext).first
    }

    /// Apply a single account changeset to SwiftData.
    private func applyAccountChangeset(
        walletRecord: PersistentWallet,
        acc: AccountChangeSetFFI
    ) {
        let accountIndex = acc.account_index
        // Stable account-type discriminants from the FFI. Used as the
        // upsert key so a load-path emit and a sync-path emit for the
        // same account collapse onto a single row — the legacy
        // `account_type_name` string was Rust's `Debug` output, which
        // differs from the canonical name the load path emits ("BIP44
        // Account" vs "Standard { index: 0, … }") and made the
        // string-keyed predicate produce duplicate rows.
        // `AccountTypeTagFFI` / `StandardAccountTypeTagFFI` come over
        // as plain `UInt8` aliases (cbindgen flat-enum projection).
        let typeTag = UInt32(acc.type_tag)
        let standardTag = UInt8(acc.standard_tag)
        let registrationIndex = acc.registration_index
        let keyClass = acc.key_class
        let userIdentityId = withUnsafeBytes(of: acc.user_identity_id) { Data($0) }
        let friendIdentityId = withUnsafeBytes(of: acc.friend_identity_id) { Data($0) }
        let typeName = accountTypeName(for: acc.type_tag, standardTag: acc.standard_tag)

        // Upsert keyed by the full account identity. We can't easily
        // express the identity tuple in a #Predicate with local `Data`
        // captures, so fetch by (walletId, accountType, accountIndex)
        // and verify the richer fields in Swift — same pattern the
        // load path uses for `applyAccountSpec`.
        let walletId = walletRecord.walletId
        let accountDescriptor = FetchDescriptor<PersistentAccount>(
            predicate: #Predicate {
                $0.wallet.walletId == walletId
                    && $0.accountType == typeTag
                    && $0.accountIndex == accountIndex
            }
        )
        let existing = (try? backgroundContext.fetch(accountDescriptor)) ?? []
        let match = existing.first { row in
            row.standardTag == standardTag
                && row.registrationIndex == registrationIndex
                && row.keyClass == keyClass
                && row.userIdentityId == userIdentityId
                && row.friendIdentityId == friendIdentityId
        }
        let account: PersistentAccount
        if let match = match {
            account = match
            account.lastUpdated = Date()
        } else {
            account = PersistentAccount(
                wallet: walletRecord,
                accountType: typeTag,
                accountIndex: accountIndex,
                accountTypeName: typeName
            )
            backgroundContext.insert(account)
        }
        // Refresh the variant-specific fields so the row stays in
        // sync with the latest emit (matches the load-path apply).
        account.standardTag = standardTag
        account.registrationIndex = registrationIndex
        account.keyClass = keyClass
        account.userIdentityId = userIdentityId
        account.friendIdentityId = friendIdentityId

        // Highest-used address pool indices.
        if acc.has_external_highest_used {
            account.externalHighestUsed = acc.external_highest_used
        }
        if acc.has_internal_highest_used {
            account.internalHighestUsed = acc.internal_highest_used
        }

        // Transactions.
        //
        // One pool per row, not one around the loop. SwiftData is Core Data
        // underneath, and every object-ID it resolves in here autoreleases an
        // `NSURL`, an `NSPathStore2` and two `CFString`s — see the pool in
        // `onQueue`. That outer pool drains only when the whole changeset is
        // done, and a large wallet's initial scan sends changesets big enough
        // for the interim to reach millions of live objects and gigabytes.
        // Draining per row keeps the peak flat regardless of batch size.
        if acc.transactions_count > 0, let txsPtr = acc.transactions {
            for i in 0..<Int(acc.transactions_count) {
                autoreleasepool {
                    upsertTransaction(account: account, tx: txsPtr[i])
                }
            }
        }

        // UTXOs added.
        if acc.utxos_added_count > 0, let utxosPtr = acc.utxos_added {
            for i in 0..<Int(acc.utxos_added_count) {
                autoreleasepool { upsertUtxo(account: account, utxo: utxosPtr[i]) }
            }
        }

        // UTXOs spent — mark them spent (keep for history).
        if acc.utxos_spent_count > 0, let spentPtr = acc.utxos_spent {
            for i in 0..<Int(acc.utxos_spent_count) {
                autoreleasepool { markUtxoSpent(spentPtr[i], walletId: walletId) }
            }
        }
    }

    // MARK: - Round-indexed lookups
    //
    // The helpers below are the only way the changeset hot path
    // (`upsertTransaction`, `upsertUtxo`, `resolveInputOutpoint`,
    // `markUtxoSpent`, `persistWalletChangesetInstantLocks`, `removePendingInputs`,
    // `persistAccountAddresses`) resolves rows by key. Each one reads
    // `roundIndex` first, and on a miss — only while the index is
    // active — fetches with `includePendingChanges = false` so the store
    // lookup stays on SQLite's indexes instead of scanning the round's
    // pending inserts in memory (see `roundIndex`); a store hit is
    // registered in the index so the same key never fetches twice in one
    // round (the store-only refetch would refresh the object and discard
    // the round's unsaved mutations — see `roundIndex`). A miss on both
    // sources may re-fetch on a later call, which is safe: there is no
    // registered object for the refresh to clobber. With no active index
    // the helpers degrade to the plain default fetch. Predicates only
    // name immutable key columns (`txid`, `outpoint`, `address` are
    // fixed at insert), so matching on store values instead of in-memory
    // values cannot miss an in-round mutation; mutable-column filters
    // (`spendingTxid` on pending rows) stay in Swift at the call sites,
    // on live values. `isDeleted` is filtered on both sources because a
    // store-only fetch still returns rows whose delete is staged but
    // unsaved.
    //
    // The sweep phase (`persistWalletChangesetSweeps`) resolves every row it
    // mutates through these same helpers — loser rows through the throwing
    // form of `fetchTransactionRow`, TXOs through `fetchTxoRow`, pending
    // rows through `pendingInputRows` — so each object it touches is
    // registered before it is written. Its two non-keyed reads are
    // pending-changes fetches, which never refresh: the once-per-round
    // tombstone scan (`fetchSweptTombstones`, whose outpoints are primed
    // into the pending-row cache before any re-point — see
    // `primePendingInputIndex`) and `endChangeset`'s collector. The
    // invariant that keeps the whole round sound is therefore simply that
    // no keyed store-only lookup ever refreshes an object carrying staged
    // state: every first touch of a key goes through a helper that
    // registers it, and a registered key never touches the store again in
    // the round. Rows a relationship hands over without a keyed lookup —
    // a displaced spender faulted in through `spendingTransaction`, a
    // winner resolved through a pending row's link — are registered at
    // that site for the same reason. The identities and dashpay-payments
    // callbacks that Rust fires after the sweeps in the same bracket do
    // not use these helpers and touch none of these entities.

    /// Resolve a `PersistentTransaction` by its unique `txid`. A failed
    /// fetch reads as a miss — the additive hot path's contract.
    private func fetchTransactionRow(txid: Data) -> PersistentTransaction? {
        try? fetchTransactionRow(txid: txid, prefetching: [])
    }

    /// Throwing form of `fetchTransactionRow`, for the sweep phase: a
    /// subtractive caller must tell "no such row" apart from a failed
    /// fetch (reporting a deletion that never happened would let Rust
    /// clear the sweep while the dead row survives), and it prefetches
    /// the relationships it is about to walk. Index-first, store-only on
    /// a miss, and the store hit is registered so the next lookup of the
    /// same txid — a later batch of this round sweeping or chaining onto
    /// it — returns the same object instead of re-fetching. The plain
    /// pending-changes fetch with no active round keeps the old behaviour
    /// for unbracketed callers. The store read goes through `modelFetcher`
    /// (verbatim `ModelContext.fetch` in production), so a test can fault
    /// it; the reconcile heal relies on that to prove a failed read stops
    /// the step instead of minting a stub over the real row.
    private func fetchTransactionRow(
        txid: Data,
        prefetching: [PartialKeyPath<PersistentTransaction>]
    ) throws -> PersistentTransaction? {
        if let known = roundIndex?.transactionsByTxid[txid] {
            return known.isDeleted ? nil : known
        }
        var descriptor = FetchDescriptor<PersistentTransaction>(
            predicate: #Predicate { $0.txid == txid }
        )
        descriptor.fetchLimit = 1
        if !prefetching.isEmpty {
            descriptor.relationshipKeyPathsForPrefetching = prefetching
        }
        if roundIndex != nil { descriptor.includePendingChanges = false }
        guard let row = try modelFetcher.fetch(descriptor, in: backgroundContext).first,
              !row.isDeleted else { return nil }
        roundIndex?.transactionsByTxid[txid] = row
        return row
    }

    /// Resolve a `PersistentTxo` by its unique 36-byte `outpoint`.
    private func fetchTxoRow(outpoint: Data) -> PersistentTxo? {
        do {
            return try fetchTxoRowChecked(outpoint: outpoint)
        } catch {
            roundMissedACoin = true
            return nil
        }
    }

    /// Throwing core of `fetchTxoRow`: `nil` is a successful miss, a read
    /// that fails throws. Round writers take the `nil` (a miss and a failed
    /// read both mean "write the row"); the reconcile passes must not,
    /// because for them a miss is an insert and a failed read is a stop.
    private func fetchTxoRowChecked(outpoint: Data) throws -> PersistentTxo? {
        if let known = roundIndex?.txosByOutpoint[outpoint] {
            return known.isDeleted ? nil : known
        }
        var descriptor = FetchDescriptor<PersistentTxo>(
            predicate: #Predicate { $0.outpoint == outpoint }
        )
        descriptor.fetchLimit = 1
        if roundIndex != nil { descriptor.includePendingChanges = false }
        guard let row = try modelFetcher.fetch(descriptor, in: backgroundContext).first,
              !row.isDeleted else { return nil }
        roundIndex?.txosByOutpoint[outpoint] = row
        return row
    }

    /// Every live `PersistentPendingInput` row keyed on `outpoint` —
    /// saved rows plus this round's staged inserts. Non-unique key, so
    /// this returns the full set; callers filter further (by
    /// `spendingTxid`, `walletId`, `createdAt`) on the live objects.
    /// Read-through like the single-object maps: the first call for a key
    /// in a round fetches the saved rows store-only, merges the staged
    /// inserts (de-duped by object identity as insurance against a save
    /// landing mid-round) and caches the set; every later call answers
    /// from the cache. That registration is load-bearing, not an
    /// optimisation — the sweep phase re-points and tombstones these rows
    /// through this helper, and a second store-only fetch of the same key
    /// would refresh those mutations away (see `roundIndex`).
    ///
    /// A failed fetch reads as "no saved rows" — the additive hot path's
    /// contract: the claim stays in the store and drains on a later upsert.
    /// Inside a round the staged rows are still answered, and the key stays
    /// unread, so that a sweep of the round reads it itself.
    private func pendingInputRows(outpoint: Data) -> [PersistentPendingInput] {
        do {
            return try pendingInputRowsChecked(outpoint: outpoint)
        } catch {
            return (roundIndex?.pendingInputsByOutpoint[outpoint] ?? []).filter { !$0.isDeleted }
        }
    }

    /// Throwing core of `pendingInputRows`: an empty result is a successful
    /// miss, a read that fails throws (and registers nothing). Taken through
    /// `modelFetcher` so a test can fault it. The reconcile heal and the sweeps
    /// use this form: a missed claim would write a coin unspent that a pending
    /// spend already covers.
    private func pendingInputRowsChecked(outpoint: Data) throws -> [PersistentPendingInput] {
        guard roundIndex != nil else {
            let descriptor = FetchDescriptor<PersistentPendingInput>(
                predicate: #Predicate { $0.outpoint == outpoint }
            )
            return try modelFetcher.fetch(descriptor, in: backgroundContext).filter { !$0.isDeleted }
        }
        if roundIndex!.pendingInputsFetched.contains(outpoint) {
            return (roundIndex!.pendingInputsByOutpoint[outpoint] ?? []).filter { !$0.isDeleted }
        }
        var descriptor = FetchDescriptor<PersistentPendingInput>(
            predicate: #Predicate { $0.outpoint == outpoint }
        )
        descriptor.includePendingChanges = false
        let saved = try modelFetcher.fetch(descriptor, in: backgroundContext)
        registerPendingInputRows(saved, outpoint: outpoint)
        return (roundIndex!.pendingInputsByOutpoint[outpoint] ?? []).filter { !$0.isDeleted }
    }

    /// Cache the saved pending rows of `outpoint` for the rest of the
    /// round, merged with whatever the round already staged under the key.
    private func registerPendingInputRows(_ saved: [PersistentPendingInput], outpoint: Data) {
        guard roundIndex != nil else { return }
        var rows = saved
        if let staged = roundIndex!.pendingInputsByOutpoint[outpoint] {
            let seen = Set(rows.map { ObjectIdentifier($0) })
            rows.append(contentsOf: staged.filter { !seen.contains(ObjectIdentifier($0)) })
        }
        roundIndex!.pendingInputsByOutpoint[outpoint] = rows
        roundIndex!.pendingInputsFetched.insert(outpoint)
    }

    /// Prime the pending-row cache for the outpoints of every unlinked row
    /// the sweep phase's once-per-round scan found: those rows are about to
    /// be re-pointed by scalar, and the re-point must never be followed by
    /// a first-touch store-only fetch of the same key (see `roundIndex`).
    /// One keyed fetch per outpoint not yet touched this round. They are a
    /// small residue, and this runs only on a round that carries sweeps.
    private func primePendingInputIndex(outpoints: Set<Data>) throws {
        guard roundIndex != nil else { return }
        for outpoint in outpoints where !roundIndex!.pendingInputsFetched.contains(outpoint) {
            _ = try pendingInputRowsChecked(outpoint: outpoint)
        }
    }

    /// Resolve the `PersistentCoreAddress` of `address` in `account`, an
    /// account of `walletId`. Another account's row at the address is not it.
    private func coreAddressRow(
        walletId: Data, account: PersistentAccount, address: String
    ) -> PersistentCoreAddress? {
        try? coreAddressRowChecked(walletId: walletId, account: account, address: address)
    }

    /// Throwing core of `coreAddressRow`: `nil` is a successful miss, a
    /// read that fails throws. The heal pass skips a coin whose address
    /// has no row, so for it a failed read must stop the step instead of
    /// reading as that skip.
    ///
    /// The account is compared in Swift, by `persistentModelID`: object
    /// identity is not stable across fetches within a context.
    private func coreAddressRowChecked(
        walletId: Data, account: PersistentAccount, address: String
    ) throws -> PersistentCoreAddress? {
        let key = CoreAddressKey(walletId: walletId, address: address)
        let rows: [PersistentCoreAddress]
        if let known = roundIndex?.coreAddresses[key] {
            rows = known
        } else {
            var descriptor = FetchDescriptor<PersistentCoreAddress>(
                predicate: #Predicate { $0.walletId == walletId && $0.address == address }
            )
            if roundIndex != nil { descriptor.includePendingChanges = false }
            rows = try modelFetcher.fetch(descriptor, in: backgroundContext)
            roundIndex?.coreAddresses[key] = rows
        }
        let accountId = account.persistentModelID
        return rows.first { !$0.isDeleted && $0.account?.persistentModelID == accountId }
    }

    private func upsertTransaction(account: PersistentAccount, tx: TransactionRecordFFI) {
        // The `account` parameter scopes the wallet-id used for the
        // input-reconciliation pass at the bottom of this method, and
        // records this account's participation in the tx via the
        // `involvedAccounts` join appended below.
        //
        // The transaction row's *funds* stay account-agnostic — a
        // single tx can land in multiple accounts (or wallets), and
        // per-wallet fund membership is recovered through the TXO
        // graph (`outputs` / `inputs`) rather than a denormalized
        // column. But this handler is invoked once per matched account
        // (the Rust changeset buckets `cs.records` by
        // `record.account_type`), including for payload-only matches —
        // a special-tx payload matching this account's provider owner /
        // voting key address with no TXO in the account. The TXO join
        // is blind to those, so we append `account` to
        // `record.involvedAccounts` to keep the involvement
        // representable at all.
        //
        let resolvedWalletId: Data = account.wallet.walletId
        let txidData = hashData(tx.txid)

        // The FFI projection always serializes the transaction body
        // (`dashcore::consensus::encode::serialize` upstream), so
        // `tx.tx_data` is non-null and `tx.tx_data_len > 0` in
        // practice. Fall back to empty `Data()` only as a defensive
        // guard against a future projection change — the
        // persister-fallback read path treats empty bytes as miss
        // (the Rust side can't decode an empty consensus buffer).
        let transactionData: Data = {
            guard let dataPtr = tx.tx_data, tx.tx_data_len > 0 else { return Data() }
            return Data(bytes: dataPtr, count: Int(tx.tx_data_len))
        }()

        // The FFI carries a real `first_seen` once the tx is in a block
        // (it surfaces the block timestamp), and for a payment a load
        // records from its `PersistentPendingBroadcast` row. Other mempool /
        // instant-send sightings arrive with 0 and delegate the observation
        // stamp to this side. Stamp the wall clock for those so a fresh send
        // doesn't sit at the epoch until it's mined.
        let firstSeen: UInt64 =
            tx.first_seen != 0 ? tx.first_seen : UInt64(Date().timeIntervalSince1970)

        // A record naming a txid a sweep already removed is upstream's
        // newer word — `CoreChangeSet::merge` documents the reachable
        // sequence: an unconfirmed transaction swept by an IS-locked
        // conflict can return chainlocked and sweep that conflict in turn.
        // The sweep deleted the row outright, so the reinstatement is an
        // ordinary insert below; its outputs come back only through the
        // `utxos_added` entries riding alongside the record, the same way
        // any transaction's outputs ordinarily arrive.
        let existing = fetchTransactionRow(txid: txidData)

        let record: PersistentTransaction
        if let existing {
            record = existing
        } else {
            record = PersistentTransaction(
                txid: txidData,
                transactionData: transactionData,
                context: tx.context,
                blockHeight: tx.block_height,
                direction: tx.direction,
                transactionType: tx.transaction_type.map { String(cString: $0) } ?? "Standard",
                netAmount: tx.net_amount,
                firstSeen: firstSeen
            )
            backgroundContext.insert(record)
            roundIndex?.transactionsByTxid[txidData] = record
        }

        record.context = tx.context
        record.blockHeight = tx.block_height
        record.blockTimestamp = tx.block_timestamp
        record.blockPosition = tx.block_position
        record.hasBlockPosition = tx.has_block_position
        let blockHashBytes = hashData(tx.block_hash)
        record.blockHash = blockHashBytes.allSatisfy { $0 == 0 } ? nil : blockHashBytes
        record.direction = tx.direction
        if let typeName = tx.transaction_type {
            record.transactionType = String(cString: typeName)
        }
        record.transactionTypeKind = tx.transaction_type_kind
        // Provider (masternode) payload — parsed on the Rust side from
        // the DIP-3 special-tx body; marshal the flat fields straight
        // onto the row (null string / `has_* == false` ⇒ nil).
        record.providerServiceAddress = tx.provider_service_address.map { String(cString: $0) }
        record.providerProTxHash = tx.has_provider_pro_tx_hash
            ? withUnsafeBytes(of: tx.provider_pro_tx_hash) { Data($0) }
            : nil
        record.providerCollateralTxid = tx.has_provider_collateral
            ? withUnsafeBytes(of: tx.provider_collateral_txid) { Data($0) }
            : nil
        record.providerCollateralVout = tx.has_provider_collateral ? tx.provider_collateral_vout : 0
        record.providerOwnerKeyHash = tx.has_provider_owner_key_hash
            ? withUnsafeBytes(of: tx.provider_owner_key_hash) { Data($0) }
            : nil
        record.providerVotingKeyHash = tx.has_provider_voting_key_hash
            ? withUnsafeBytes(of: tx.provider_voting_key_hash) { Data($0) }
            : nil
        // The shared last-writer scalars, kept for unscoped display. The
        // per-wallet values arrive through `persistTransactionAccounting`.
        record.netAmount = tx.net_amount
        record.fee = tx.has_fee ? tx.fee : nil
        if let labelPtr = tx.label {
            record.label = String(cString: labelPtr)
        }
        // Once mined, `tx.first_seen` carries the block timestamp —
        // adopt it. While still unconfirmed it is mostly 0; keep whatever
        // stamp the row already has rather than zeroing it, and stamp
        // rows that never got one (placeholder rows from `upsertUtxo`,
        // rows persisted before insert-time stamping existed).
        if tx.first_seen != 0 || record.firstSeen == 0 {
            record.firstSeen = firstSeen
        }
        record.transactionData = transactionData
        record.lastUpdated = Date()

        // Record this account's participation in the tx. Idempotent:
        // SPV re-upserts the same (account, tx) pair on every touch, so
        // append only when the account isn't already linked. Compare by
        // `persistentModelID` — object identity isn't stable across
        // fetches within a context, but the model id is. This is the
        // sole carrier of payload-only involvement (no TXO in the
        // account); for ordinary funded txs it harmlessly duplicates
        // the TXO-derived membership, which the per-account union
        // de-dups.
        if !record.involvedAccounts.contains(where: {
            $0.persistentModelID == account.persistentModelID
        }) {
            record.involvedAccounts.append(account)
        }

        // Walk every input in this transaction and reconcile it
        // against the `PersistentTxo` table. The FFI populates
        // `input_outpoints` from `tx.input.iter()` directly, so the
        // list survives even when the wallet's in-memory `self.utxos`
        // didn't classify the input as ours at processing time —
        // that gap was the silent-drop path that left
        // `PersistentTxo.isSpent` stuck at false on out-of-order
        // arrival. For each input outpoint:
        //   1. Look up the matching `PersistentTxo`.
        //   2. If found → set `isSpent` and link `spendingTransaction`.
        //   3. If not found → write a `PersistentPendingInput` row;
        //      the matching `upsertUtxo` will pick it up later and
        //      delete the pending row in the same pass.
        if let inPtr = tx.input_outpoints, tx.input_outpoints_count > 0 {
            for i in 0..<Int(tx.input_outpoints_count) {
                let entry = inPtr[i]
                let prevTxid = withUnsafeBytes(of: entry.txid) { Data($0) }
                let outpoint = PersistentTxo.makeOutpoint(txid: prevTxid, vout: entry.vout)
                resolveInputOutpoint(
                    outpoint: outpoint,
                    inputIndex: UInt32(i),
                    spendingTransaction: record,
                    spendingTxid: txidData,
                    walletId: resolvedWalletId
                )
            }
        }
    }

    /// `true` if the spending tx has reached a confirmed context. Used
    /// to gate `isSpent` writes so a mempool-sighting alone — which is
    /// reversible by RBF or mempool eviction — doesn't permanently flip
    /// the input TXO out of the unspent set. The TXO becomes truly spent
    /// only when the spending tx lands in a block; until then the
    /// persisted state reflects "still spendable from this row's POV",
    /// and the catch-up classifier on the next launch reloads the
    /// row and recognises it as ours when the block arrives.
    private static func spendIsInBlock(_ tx: PersistentTransaction) -> Bool {
        tx.context >= TransactionContextType.inBlock.rawValue
    }

    /// Whether a TXO's existing spender link must survive an arriving
    /// record that also claims the outpoint. The link is this store's spend
    /// attribution, and the sweep release veto trusts it
    /// (`releaseIsVetoed`): a network-final spender's link must never be
    /// stolen by a later conflicting record — upstream prunes a chainlocked
    /// spender to a bare txid (and after a restart holds no history at
    /// all), so a loser reusing that coin arrives with upstream unable to
    /// see the settled claim, and its own eventual sweep names the coin
    /// released. With the link intact the release is refused; with it
    /// stolen, the provably consumed coin reads unspent after the next
    /// restart — a guaranteed double spend.
    ///
    /// Kept when the existing spender is network-final: IS-locked,
    /// in-block, or chainlocked. Two mempool spenders keep
    /// last-writer-wins. The single sanctioned takeover mirrors DIP-10
    /// precedence: a chainlocked arrival may take the coin from a spender
    /// that was only IS-locked — a plain in-block arrival may not, exactly
    /// as upstream's sweep gate refuses a plain block against a signed
    /// lock. A re-emit of the same spender is never a takeover. A swept
    /// spender needs no exclusion here: its row is deleted by its sweep,
    /// and a deleted row links nothing.
    private static func settledSpenderLinkIsKept(
        existingTxid: Data,
        existingContext: UInt32,
        newTxid: Data,
        newContext: UInt32
    ) -> Bool {
        guard existingTxid != newTxid else { return false }
        guard existingContext >= TransactionContextType.instantSend.rawValue else {
            return false
        }
        let chainlockOverIsLock =
            newContext >= TransactionContextType.inChainLockedBlock.rawValue
            && existingContext == TransactionContextType.instantSend.rawValue
        return !chainlockOverIsLock
    }

    /// Mark the `PersistentTxo` whose 36-byte `outpoint` matches the
    /// given input as spent and link it to `spendingTransaction`.
    /// If no matching TXO exists yet (in-Swift out-of-order, or
    /// load_from_persistor missed it), write a
    /// `PersistentPendingInput` row so the next `upsertUtxo` for
    /// that outpoint can resolve the linkage.
    private func resolveInputOutpoint(
        outpoint: Data,
        inputIndex: UInt32,
        spendingTransaction: PersistentTransaction,
        spendingTxid: Data,
        walletId: Data
    ) {
        if let txo = fetchTxoRow(outpoint: outpoint) {
            // Flag and link move together under `reconcileSpendObservation`'s
            // rule — including the sweep term: a TXO a sweep is holding
            // (`supersededByTxid` set) was proved consumed by a winner this
            // record may know nothing about, and the verdict never lowers
            // it. The sharp case is the winner's own record arriving
            // IS-locked — a context below in-block — for a coin the sweep
            // already settled: the link is adopted, the hold stays.
            adoptSpendObservation(txo: txo, spender: spendingTransaction, inputIndex: inputIndex)
            // A pending entry from an earlier write is now stale —
            // resolved by this fetch. Drop it.
            removePendingInputs(for: outpoint, of: walletId)
        } else {
            // Defer: record a pending row so a future `upsertUtxo`
            // can complete the link. Writing one row per input is
            // cheap; the cascade-delete relationship + the resolve
            // path in `upsertUtxo` keep the table from growing
            // unbounded.
            //
            // Skip the write if an ordinary pending row for this exact
            // (outpoint, spending-tx, wallet) triple already exists —
            // re-upserts of the same transaction would otherwise produce
            // duplicate pending rows that all resolve to the same TXO,
            // wasting fetch work on the resolve side. The key includes
            // the recording wallet: a second wallet recording the same
            // transaction gets its own claim row, because every sweep
            // decision on a pending row is scoped by that tag and a
            // release computed by one wallet must never decide another
            // wallet's claim. A tombstone does not occupy the key: it is
            // the sweep's hold, not this record's claim, and the drain
            // reads the vin index and the spender link off the ordinary
            // row while the tombstone supplies only the stamp. The
            // mutable halves (`spendingTxid`, `isSweptTombstone`) are
            // compared in Swift on the live rows. A claim a sweep detached
            // from this very transaction has its row back, and is linked again.
            let own = pendingInputRows(outpoint: outpoint).filter {
                !$0.isSweptTombstone && $0.walletId == walletId
            }
            roundOutdatedClaims += own.filter(Self.isDetached)
            if let known = own.first(where: { $0.spendingTxid == spendingTxid }) {
                if known.spendingTransaction == nil {
                    known.spendingTransaction = spendingTransaction
                }
            } else {
                let pending = PersistentPendingInput(
                    outpoint: outpoint,
                    inputIndex: inputIndex,
                    spendingTxid: spendingTxid,
                    spendingTransaction: spendingTransaction,
                    walletId: walletId
                )
                backgroundContext.insert(pending)
                roundIndex?.pendingInputsByOutpoint[outpoint, default: []].append(pending)
            }
        }
    }

    /// Drop `walletId`'s `PersistentPendingInput` rows keyed on `outpoint`.
    /// Called after a successful `PersistentTxo` mark-spent so the
    /// pending entries don't linger as orphans. Another wallet's rows stay:
    /// what this wallet recorded is no verdict for that one.
    ///
    /// A detached claim waits for the end of the round (see
    /// `roundOutdatedClaims`).
    private func removePendingInputs(for outpoint: Data, of walletId: Data) {
        // Deletes are not unregistered from `roundIndex` — the stale
        // entry answers `isDeleted == true` and every lookup filters on
        // that (see the index's doc).
        for row in pendingInputRows(outpoint: outpoint) where row.walletId == walletId {
            if inChangeset && Self.isDetached(row) {
                roundOutdatedClaims.append(row)
            } else {
                backgroundContext.delete(row)
            }
        }
    }

    private func upsertUtxo(account: PersistentAccount, utxo: UtxoEntryFFI) {
        // Pull the per-account wallet id once. Used both for the new
        // `PersistentTxo.walletId` denorm (so per-wallet predicates
        // can hit a single column) and for stub-tx routing below.
        let resolvedWalletId: Data = account.wallet.walletId

        let txidData = hashData(utxo.outpoint.txid)
        let outpoint = PersistentTxo.makeOutpoint(txid: txidData, vout: utxo.outpoint.vout)
        let record: PersistentTxo
        let redelivered: Bool
        if let existing = fetchTxoRow(outpoint: outpoint) {
            record = existing
            redelivered = true
            // Backfill if the account or wallet linkage is missing —
            // the per-wallet query path filters on TXO.walletId, so
            // an empty value would silently hide the row.
            if record.account == nil {
                record.account = account
                // Linked while its account was unknown, maybe to another
                // account's row. Linked again below.
                if record.coreAddress?.account?.persistentModelID != account.persistentModelID {
                    record.coreAddress = nil
                }
            }
            if record.walletId.isEmpty, !resolvedWalletId.isEmpty {
                record.walletId = resolvedWalletId
                // Linked while its wallet was unknown, maybe to another
                // wallet's row. Linked again below.
                if record.coreAddress?.walletId != resolvedWalletId { record.coreAddress = nil }
            }
        } else {
            // Look up the containing transaction. Upstream sends the
            // transaction record before its TXOs in the same flush,
            // so it should already be in the context. If not, create
            // a stub keyed by txid so the cascade-delete invariant
            // (TXO cannot exist without its creating transaction)
            // holds; the real record will overwrite the stub when it
            // arrives. Note we no longer set `parentTx.account` —
            // transactions don't carry account linkage anymore (they
            // can span multiple accounts).
            let parentTx: PersistentTransaction
            if let existingTx = fetchTransactionRow(txid: txidData) {
                parentTx = existingTx
            } else {
                // Stub row — `transactionData` is left as empty
                // `Data()` on purpose. The real upsert (which has the
                // tx bytes) overwrites every field including
                // `transactionData` when it arrives. An orphaned
                // stub (real upsert never lands) reads back as empty
                // bytes, which the persister-fallback decode path
                // treats as miss.
                parentTx = PersistentTransaction(txid: txidData, transactionData: Data())
                backgroundContext.insert(parentTx)
                roundIndex?.transactionsByTxid[txidData] = parentTx
            }

            let script: Data = {
                guard let p = utxo.script_pubkey, utxo.script_pubkey_len > 0 else { return Data() }
                return Data(bytes: p, count: Int(utxo.script_pubkey_len))
            }()
            let addressStr = utxo.address.map { String(cString: $0) } ?? ""
            record = PersistentTxo(
                transaction: parentTx,
                vout: utxo.outpoint.vout,
                amount: utxo.amount,
                address: addressStr,
                scriptPubKey: script,
                height: utxo.height
            )
            record.account = account
            record.walletId = resolvedWalletId
            backgroundContext.insert(record)
            roundIndex?.txosByOutpoint[outpoint] = record
            redelivered = false
        }

        record.amount = utxo.amount
        record.height = utxo.height
        record.isCoinbase = utxo.is_coinbase
        record.isConfirmed = utxo.is_confirmed
        // A mined record does not show its lock, which stays all the same (see
        // `persistWalletChangesetInstantLocks`).
        record.isInstantLocked = record.isInstantLocked || utxo.is_instantlocked
        record.isLocked = utxo.is_locked
        record.lastUpdated = Date()

        // The wallet is handing a coin it already materialised back as
        // UNSPENT, and it follows the wallet: `isSpent` and the sweep stamp
        // clear together. The wallet knows this coin, so any network-final
        // spender of it is wallet-relevant by BIP158 prevout matching and
        // its own scan re-discovers the spend; refusing the re-delivery
        // would instead lock a real coin out forever after a reorg of the
        // winner — and a row with `isSpent == true` is never restored to
        // Rust again. The same rule as the reference store's upsert valve,
        // which holds only never-materialised placeholders; here those are
        // the tombstones the drain below resolves. The one exception is a
        // settled spender: confirmed evidence on record is never displaced
        // by a re-delivery (the pending-input resolve and the spend emit
        // own that link). What settles it is Rust's to say, for this wallet
        // (`context(of:for:)`). With no linked spender there is
        // no txid to check, so the row clears.
        // The engine's verdict on this very output, if it did NOT credit
        // it (see `roundUtxoCreditVerdicts`). Any verdict vetoes the
        // recovery clear below: the wallet is not handing this coin back
        // as unspent — its record merely still names the output as ours.
        let creditVerdict = roundUtxoCreditVerdicts[outpoint]
        if creditVerdict == nil, redelivered, record.isSpent {
            let settledSpender = record.spendingTransaction.map {
                isSettled($0, for: resolvedWalletId)
            } ?? false
            if !settledSpender {
                record.isSpent = false
                record.supersededByTxid = nil
                if record.spendingTransaction == nil {
                    record.spendingInputIndex = nil
                }
            }
        }
        if let creditVerdict {
            switch creditVerdict.verdict {
            case UtxoCreditVerdictCode.observedSpent, UtxoCreditVerdictCode.doomed:
                // Block-context evidence that a coin is not spendable: the
                // wallet observed a block spending it before the output was
                // recognised (the spender may never have been recorded —
                // rust-dashcore#992), or the record can never confirm. The
                // row is written spent with no spender link; `isSpent` is
                // monotonic, so a row already spent is left as it is.
                if record.isSpent {
                    roundUtxoCreditTally.alreadySpent += 1
                } else {
                    record.isSpent = true
                    if creditVerdict.verdict == UtxoCreditVerdictCode.observedSpent {
                        roundUtxoCreditTally.observedSpent += 1
                    } else {
                        roundUtxoCreditTally.doomed += 1
                    }
                }
            default:
                // No context: the coin was taken between emit and drain, or
                // carries an account-level spent mark. The spender's own
                // record or the sweep callback settles it; here the verdict
                // only kept the recovery clear from resurrecting the row.
                roundUtxoCreditTally.uncredited += 1
            }
        }

        // Attach the `PersistentCoreAddress` row, if we have one. The
        // address-emit pass typically runs ahead of the SPV-utxo pass
        // within a flush, so the row should exist; if it doesn't (TXO
        // paid to an address outside our pool, or out-of-order flush),
        // leave the relationship nil — `record.address` stays as the
        // authoritative identifier. Another account's row at the address
        // is not taken for it: the pool write of the coin's own account
        // links it.
        if record.coreAddress == nil, !record.address.isEmpty, let owner = record.account {
            if let coreAddr = coreAddressRow(
                walletId: record.walletId, account: owner, address: record.address) {
                record.coreAddress = coreAddr
            }
        }

        drainPendingInputs(into: record, resolvedWalletId: resolvedWalletId)
    }

    /// Resolve any deferred spend signal that landed before this TXO
    /// existed. `upsertTransaction` writes a `PersistentPendingInput` row
    /// for every input outpoint whose previous-output isn't in SwiftData
    /// yet; the matching upsert here drains those rows and stamps
    /// `isSpent` on the TXO. Symmetric with the resolve path in
    /// `upsertTransaction`, so the spend signal is order-independent at
    /// this layer regardless of which side arrives first. The drain body
    /// (`applyPendingInputs`) is shared by `upsertUtxo` and the store
    /// reconcile's heal path (`reconcileHealMissingTxos`), so both writers
    /// honour the same tombstone precedence and spender-adoption rules; the
    /// heal feeds it through the throwing reads.
    private func drainPendingInputs(into record: PersistentTxo, resolvedWalletId: Data) {
        applyPendingInputs(
            pendingInputRows(outpoint: record.outpoint),
            into: record,
            resolvedWalletId: resolvedWalletId
        )
    }

    /// The drain itself, over rows the caller already read. `upsertUtxo`
    /// reads them through the forgiving `pendingInputRows` (a failed read is
    /// a miss); the reconcile heal reads them through the throwing form, so a
    /// failed read stops the step instead of writing the coin unspent.
    private func applyPendingInputs(
        _ pendingRows: [PersistentPendingInput],
        into record: PersistentTxo,
        resolvedWalletId: Data
    ) {
        if !pendingRows.isEmpty {
            // Another wallet's claim can stand on a block a fork took
            // from this one, or that this one has yet to reach. It stays that
            // wallet's: a spend this wallet sees arrives with its own record.
            // A detached claim has no spender, and waits for its wallet's own
            // sweep. Oldest first, the order the adoption pass below walks.
            let claims = pendingRows.sorted(by: { $0.createdAt < $1.createdAt }).compactMap { pending in
                pending.spendingTransaction.map { (pending: pending, spender: $0) }
            }.filter {
                claimCounts(
                    of: $0.spender, for: resolvedWalletId, own: $0.pending.walletId == resolvedWalletId
                )
            }
            // A tombstone is not an observation — it is a sweep's settled
            // verdict that its winner consumed this coin — so it outranks
            // every ordinary row regardless of age, and a drained tombstone
            // STAMPS: `isSpent = true`, `supersededByTxid = winner`, and
            // nothing else. It never mints a spender link or a vin index —
            // its `inputIndex` is the LOSER'S vin, and the winner it names
            // need not spend this coin at that position (or at all: the
            // hold means "some survivor took it"). A sweep's winner is
            // already final, so `isSpent` does not gate on resolving a
            // spender the way an ordinary pending spend does;
            // `supersededByTxid` is what makes the mark durable. Rows are
            // per (outpoint, winner, wallet), and only this wallet's own count.
            let tombstones = pendingRows.filter { $0.isSweptTombstone && $0.walletId == resolvedWalletId }
            if let tombstone = tombstones.max(by: { $0.createdAt < $1.createdAt }) {
                record.isSpent = true
                record.supersededByTxid = tombstone.spendingTxid
            }
            // Reconcile EVERY deferred ordinary observation, not just the
            // newest — the rows are about to be deleted, and picking one
            // would let a mempool competitor recorded after a confirmed
            // spender erase that confirmed evidence with the rows. The
            // per-row rule is order-independent by construction (a settled
            // spender is never displaced by a lower-context one, `isSpent`
            // is monotonic), so the oldest-first pass converges to the
            // same state any order would. Attribution survives a coexisting
            // tombstone this way: the winner's own record staged its
            // ordinary row moments before the sweep, and that row — not
            // the tombstone — carries the link and the right vin index.
            for (pending, spender) in claims {
                // Resolved through the relationship and not the index, so it is
                // registered: a first-touch store fetch of this txid would
                // refresh away any staged writes it carries (see `roundIndex`).
                roundIndex?.transactionsByTxid[spender.txid] = spender
                adoptSpendObservation(txo: record, spender: spender, inputIndex: pending.inputIndex)
            }
            record.lastUpdated = Date()
            for row in tombstones + claims.map(\.pending) {
                backgroundContext.delete(row)
            }
        }
    }

    /// The one rule every spend-linkage writer follows — the record pass
    /// (`resolveInputOutpoint`), the `utxos_spent` emit (`markUtxoSpent`)
    /// and the pending-row drain (`upsertUtxo`) all route through
    /// `adoptSpendObservation`, which applies this verdict.
    ///
    /// - `isSpent` is MONOTONIC: `existing || incoming in block || stamped`.
    ///   A stamped hold (`supersededByTxid`) is a sweep's settled verdict
    ///   and outranks any observation; a spender in a block the coin's own
    ///   wallet can believe sets it (`blockSpends`); nothing
    ///   on these channels lowers it. A coin the wallet holds unspent again
    ///   comes back through `utxos_added`, whose recovery clear is the one
    ///   path down (see `upsertUtxo`).
    /// - The link follows `settledSpenderLinkIsKept`: a network-final
    ///   spender keeps its link against a conflicting arrival (DIP-10
    ///   precedence decides the one takeover), a mempool spender yields to
    ///   the newest observation, and a re-observation of the linked spender
    ///   keeps it. A stamped, unlinked row ADOPTS the arriving spender's
    ///   link — the attribution `walletFundedTransaction` reads — while the
    ///   hold stays: the hold is the stamp, not the link.
    private static func reconcileSpendObservation(
        currentSpenderTxid: Data?,
        currentSpenderContext: UInt32?,
        currentIsSpent: Bool,
        currentIsStamped: Bool,
        incoming: PersistentTransaction,
        spentInBlock: Bool,
        incomingTxid: Data
    ) -> (adoptLink: Bool, isSpent: Bool) {
        let isSpent = currentIsSpent || spentInBlock || currentIsStamped
        if let currentSpenderTxid, let currentSpenderContext,
           settledSpenderLinkIsKept(
               existingTxid: currentSpenderTxid,
               existingContext: currentSpenderContext,
               newTxid: incomingTxid,
               newContext: incoming.context
           ) {
            return (adoptLink: false, isSpent: isSpent)
        }
        return (adoptLink: true, isSpent: isSpent)
    }

    /// Apply `reconcileSpendObservation`'s verdict for `spender` to `txo` —
    /// the single link writer for every channel. `inputIndex` is the
    /// spender's vin for this coin when the channel carries it (the record
    /// pass and a drained ordinary pending row do; the `utxos_spent` emit
    /// does not).
    ///
    /// A spender the link moves away from is registered in the round index
    /// before it is displaced: the relationship faulted it into the context
    /// without any keyed lookup, and if a later store-only first-touch
    /// fetch of its txid (the sweep phase looking up a loser this record
    /// just beat) refreshed it, the refresh would reset its `inputs`
    /// inverse and with it this very link — durably, since a chainlock
    /// promotion never re-emits the record (see `roundIndex`).
    private func adoptSpendObservation(
        txo: PersistentTxo,
        spender: PersistentTransaction,
        inputIndex: UInt32?
    ) {
        let currentSpender = txo.spendingTransaction
        // A block that spends nothing for the coin's wallet holds no link.
        let currentContext = currentSpender.map {
            !Self.spendIsInBlock($0) || blockSpends(txo, spender: $0)
                ? $0.context : TransactionContextType.mempool.rawValue
        }
        let verdict = Self.reconcileSpendObservation(
            currentSpenderTxid: currentSpender?.txid,
            currentSpenderContext: currentContext,
            currentIsSpent: txo.isSpent,
            currentIsStamped: txo.supersededByTxid != nil,
            incoming: spender,
            spentInBlock: blockSpends(txo, spender: spender),
            incomingTxid: spender.txid
        )
        var changed = false
        if txo.isSpent != verdict.isSpent {
            txo.isSpent = verdict.isSpent
            changed = true
        }
        if verdict.adoptLink {
            if let currentSpender, currentSpender.txid != spender.txid {
                roundIndex?.transactionsByTxid[currentSpender.txid] = currentSpender
                txo.spendingTransaction = spender
                changed = true
            } else if currentSpender == nil {
                txo.spendingTransaction = spender
                changed = true
            }
            // The canonical vin index, so the detail view can render inputs
            // in serialized order.
            if let inputIndex, txo.spendingInputIndex != inputIndex {
                txo.spendingInputIndex = inputIndex
                changed = true
            }
        }
        if changed {
            txo.lastUpdated = Date()
        }
    }

    /// Whether the block of `spender` spends `txo` for the wallet the coin is
    /// of. Another wallet's record links the coin too, but a fork never reaches
    /// a wallet that had yet to see that block, so nothing would undo the flag.
    /// A coin whose wallet is unknown takes the block as it stands.
    private func blockSpends(_ txo: PersistentTxo, spender: PersistentTransaction) -> Bool {
        guard Self.spendIsInBlock(spender) else { return false }
        guard let walletId = Self.resolvedWalletId(of: txo) else { return true }
        return isSettled(spender, for: walletId)
    }

    private func markUtxoSpent(_ entry: SpentOutPointFFI, walletId: Data) {
        let outpoint = PersistentTxo.makeOutpoint(
            txid: hashData(entry.outpoint.txid),
            vout: entry.outpoint.vout
        )
        guard let txo = fetchTxoRow(outpoint: outpoint) else {
            return
        }
        // Link the spending transaction. The FFI now carries
        // `spending_txid` alongside the outpoint (the txid of the
        // `TransactionRecord` whose inputs included this outpoint),
        // so we can resolve the parent and set the relationship.
        // If the spending tx hasn't landed in SwiftData yet (rare
        // — same-flush ordering normally upserts the tx before
        // its spent-outpoint emit) leave the relationship nil; the
        // next flush carrying that tx triggers another upsert
        // round and eventually catches up.
        let spendingTxid = hashData(entry.spending_txid)
        var spendingTx: PersistentTransaction? = nil
        if !spendingTxid.isEmpty, !spendingTxid.allSatisfy({ $0 == 0 }) {
            if txo.spendingTransaction?.txid == spendingTxid {
                spendingTx = txo.spendingTransaction
            } else {
                spendingTx = fetchTransactionRow(txid: spendingTxid)
            }
        }
        // When the spending tx isn't resolved this flush, leave the row
        // alone instead of writing `false`: the next upsert round carrying
        // the spending tx will run `resolveInputOutpoint` and settle it
        // then. Writing `false` here would flap a previously-true
        // `isSpent` on every reordered emit.
        if let spending = spendingTx {
            // Flag and link move together — see
            // `reconcileSpendObservation` for the finality rule, stamped
            // hold included: this emit can carry the sweep winner's own
            // IS-locked spend of a coin the sweep already proved consumed,
            // and the monotonic flag keeps the durable hold out of the
            // restore set until the winner reaches a block.
            adoptSpendObservation(txo: txo, spender: spending, inputIndex: nil)
        }
        txo.lastUpdated = Date()
        // The spend signal landed both via the legacy
        // `utxos_spent` slice (this path) and — assuming the
        // spending tx's record was emitted in the same flush —
        // through `upsertTransaction`'s reconciliation pass. Both
        // resolve to the same TXO row, but the latter may have
        // written a `PersistentPendingInput` row when the TXO
        // didn't yet exist. Drain any leftover pending rows for
        // this outpoint so they don't linger as orphans.
        removePendingInputs(for: outpoint, of: walletId)
    }

    private func addDelta(_ base: UInt64, _ delta: Int64) -> UInt64 {
        if delta >= 0 {
            return base.addingReportingOverflow(UInt64(delta)).0
        }
        let sub = UInt64(-delta)
        return base >= sub ? base - sub : 0
    }

    // MARK: - Callbacks

    /// Explicit semantic capability declaration passed alongside (not inside)
    /// the established callback vtable by the additive manager-create API.
    func makePersistenceCapabilities() -> PersistenceCapabilitiesFFI {
        PersistenceCapabilitiesFFI(
            version: PlatformWalletPersistenceCapabilities.version1,
            reserved: 0,
            bits: PlatformWalletPersistenceCapabilities.atomicChangesets
                | PlatformWalletPersistenceCapabilities.invitations
                | PlatformWalletPersistenceCapabilities.assetLockFundingIndices
                | PlatformWalletPersistenceCapabilities.shieldedViewingKeys
                | PlatformWalletPersistenceCapabilities.providerTransactions
                | PlatformWalletPersistenceCapabilities.unsignedTokenStorage
                | PlatformWalletPersistenceCapabilities.walletRestore
                | PlatformWalletPersistenceCapabilities.dpnsNameStates
                | PlatformWalletPersistenceCapabilities.trackedAssetLocks
                | PlatformWalletPersistenceCapabilities.trackedMasternodes
                | PlatformWalletPersistenceCapabilities.coreSweepRemoval
                | PlatformWalletPersistenceCapabilities.dashpayPayments
                | PlatformWalletPersistenceCapabilities.assetLockOperationIds
                | PlatformWalletPersistenceCapabilities.assetLockShieldedRecipients
                | PlatformWalletPersistenceCapabilities.privateContactRequestScanState
                | PlatformWalletPersistenceCapabilities.outpointLocks
                | PlatformWalletPersistenceCapabilities.assetLockIdentityRecipients
                | PlatformWalletPersistenceCapabilities.assetLockPlatformAddressRecipients
                | PlatformWalletPersistenceCapabilities.pendingBroadcasts
                | (storesP2pqkhAddresses
                    ? PlatformWalletPersistenceCapabilities.platformP2pqkhAddresses : 0)
        )
    }

    /// Additive callbacks live in their own size/version-tagged structure so
    /// Rust never reads beyond the established unsized callback vtable used by
    /// older hosts.
    func makePersistenceCallbacksExtension() -> PersistenceCallbacksExtension {
        var extensionCallbacks = PersistenceCallbacksExtension()
        extensionCallbacks.struct_size = UInt(MemoryLayout<PersistenceCallbacksExtension>.size)
        extensionCallbacks.version = UInt32(PLATFORM_WALLET_PERSISTENCE_CALLBACKS_EXTENSION_VERSION)
        extensionCallbacks.reserved = 0
        extensionCallbacks.on_persist_dpns_name_states_fn = persistDpnsNameStatesCallback
        extensionCallbacks.on_persist_tracked_masternodes_fn = persistTrackedMasternodesCallback
        extensionCallbacks.on_load_tracked_masternodes_fn = loadTrackedMasternodesCallback
        extensionCallbacks.on_load_tracked_masternodes_free_fn = loadTrackedMasternodesFreeCallback
        // Sweeps negotiate through this size-tagged structure rather than
        // riding `WalletChangeSetFFI` because that struct crosses by bare
        // pointer: `struct_size` above is what proves to an older native
        // library that this slot exists, and proves to this build that an
        // older library will simply never call it — rather than either side
        // reading memory the other never allocated.
        extensionCallbacks.on_persist_wallet_changeset_sweeps_fn =
            persistWalletChangesetSweepsCallback
        // The numeric chainlock height rides its own slot for the same
        // reason: the bincode chainlock bytes on `WalletChangeSetFFI` are
        // opaque to this side, and the tombstone-collection finality
        // boundary `min(chainlockHeight, syncedHeight)` needs the number.
        extensionCallbacks.on_persist_wallet_changeset_chain_lock_height_fn =
            persistWalletChangesetChainLockHeightCallback
        // The engine's credit verdicts — the outputs a round's records call
        // ours that the engine did not credit — ride a slot of their own
        // for the same reason, and are fired BEFORE the changeset callback
        // so `upsertUtxo` has them in hand (see `roundUtxoCreditVerdicts`).
        extensionCallbacks.on_persist_wallet_changeset_utxo_verdicts_fn =
            persistWalletChangesetUtxoVerdictsCallback
        extensionCallbacks.on_persist_identity_balance_block_time_fn = persistIdentityBalanceBlockTimeCallback
        extensionCallbacks.on_load_identity_balance_block_time_fn = loadIdentityBalanceBlockTimeCallback
        extensionCallbacks.on_persist_asset_lock_operation_id_fn = persistAssetLockOperationIdCallback
        extensionCallbacks.on_load_asset_lock_operation_id_fn = loadAssetLockOperationIdCallback
        extensionCallbacks.on_persist_asset_lock_shielded_recipient_fn =
            persistAssetLockShieldedRecipientCallback
        extensionCallbacks.on_load_asset_lock_shielded_recipient_fn =
            loadAssetLockShieldedRecipientCallback
        extensionCallbacks.on_persist_asset_lock_identity_recipient_fn =
            persistAssetLockIdentityRecipientCallback
        extensionCallbacks.on_load_asset_lock_identity_recipient_fn =
            loadAssetLockIdentityRecipientCallback
        extensionCallbacks.on_persist_asset_lock_platform_address_recipients_fn =
            persistAssetLockPlatformAddressRecipientsCallback
        extensionCallbacks.on_load_asset_lock_platform_address_recipients_fn =
            loadAssetLockPlatformAddressRecipientsCallback
        extensionCallbacks.on_persist_private_contact_scan_state_fn = persistPrivateContactScanStateCallback
        extensionCallbacks.on_load_private_contact_scan_state_fn = loadPrivateContactScanStateCallback
        extensionCallbacks.on_load_private_contact_scan_state_free_fn =
            loadPrivateContactScanStateFreeCallback
        extensionCallbacks.on_load_private_contact_scan_state_wallets_fn =
            loadPrivateContactScanStateWalletsCallback
        extensionCallbacks.on_load_private_contact_scan_state_wallets_free_fn =
            loadPrivateContactScanStateWalletsFreeCallback
        // Locked outpoints (masternode collateral, and outpoints locked by
        // hand) persist through their own rows and come back per wallet on
        // load; a lock needs no coin behind it, so it has no place on the
        // frozen changeset struct's TXO rows.
        extensionCallbacks.on_persist_wallet_changeset_outpoint_locks_fn =
            persistWalletChangesetOutpointLocksCallback
        extensionCallbacks.on_load_wallet_locked_outpoints_fn = loadWalletLockedOutpointsCallback
        extensionCallbacks.on_load_wallet_locked_outpoints_free_fn =
            loadWalletLockedOutpointsFreeCallback
        // Each account's balance, for `PersistentAccount.balanceConfirmed` /
        // `balanceUnconfirmed`, rides a slot of its own because the frozen
        // `AccountChangeSetFFI` cannot grow balance fields. Rust fires it
        // right after the changeset callback in the same round.
        extensionCallbacks.on_persist_wallet_changeset_account_balances_fn =
            persistWalletChangesetAccountBalancesCallback
        // A rebuilt outbound DashPay account drops its stored pool rows in
        // the round that registers it again.
        extensionCallbacks.on_reset_account_address_pools_fn = resetAccountAddressPoolsCallback
        // The wallets' own post-quantum Platform addresses, only for a host
        // that asked to store them.
        if storesP2pqkhAddresses {
            extensionCallbacks.on_persist_p2pqkh_addresses_fn = persistP2pqkhAddressesCallback
            extensionCallbacks.on_load_wallet_p2pqkh_addresses_fn = loadWalletP2pqkhAddressesCallback
            extensionCallbacks.on_load_wallet_p2pqkh_addresses_free_fn =
                loadWalletP2pqkhAddressesFreeCallback
        }
        // Per-wallet transaction accounting exactly as Rust computes it:
        // after each round's changeset, and once per wallet at load for
        // stored rows that have none yet (Rust reads them back, computes,
        // and writes the rows plus the completion marker in one round).
        extensionCallbacks.on_persist_transaction_accounting_fn = persistTransactionAccountingCallback
        extensionCallbacks.on_load_core_history_for_accounting_fn = loadCoreHistoryForAccountingCallback
        extensionCallbacks.on_load_core_history_for_accounting_free_fn =
            loadCoreHistoryForAccountingFreeCallback
        extensionCallbacks.on_persist_core_history_accounted_fn = persistCoreHistoryAccountedCallback
        // Wiring it is what tells Rust that this store follows chain forks.
        extensionCallbacks.on_persist_chain_truncation_fn = persistChainTruncationCallback
        // A lock can come after the block, where no record shows it.
        extensionCallbacks.on_persist_wallet_changeset_instant_locks_fn =
            persistWalletChangesetInstantLocksCallback
        // The DashPay backfill record comes back on the wallet's restore
        // entry. It needs no capability bit: Rust counts it as durable from
        // this slot and the atomic rounds declared above.
        extensionCallbacks.on_persist_wallet_dashpay_backfill_fn = persistWalletDashPayBackfillCallback
        // A signed transaction is stored before it is sent, and comes back at
        // the next load if the app did not survive the send.
        extensionCallbacks.on_persist_wallet_changeset_pending_broadcasts_fn =
            persistWalletChangesetPendingBroadcastsCallback
        extensionCallbacks.on_load_wallet_pending_broadcasts_fn = loadWalletPendingBroadcastsCallback
        extensionCallbacks.on_load_wallet_pending_broadcasts_free_fn =
            loadWalletPendingBroadcastsFreeCallback
        return extensionCallbacks
    }

    /// Build `PersistenceCallbacks` that point to this handler.
    ///
    /// **Transfers ownership of a strong reference to Rust**: the context
    /// is `passRetained`, and `release_fn` balances that retain exactly
    /// once — when the Rust manager and every background worker holding
    /// its persister have dropped their references (possibly on a Rust
    /// thread, possibly after `destroy` returns if a worker straggles).
    /// ARC therefore cannot free this handler while any Rust worker can
    /// still call back into it, no matter how teardown went.
    ///
    /// If manager creation fails, Rust never took the reference — the
    /// caller must balance the retain itself (see `configure`).
    func makeCallbacks() -> PersistenceCallbacks {
        let contextPtr = Unmanaged.passRetained(self).toOpaque()
        var cb = PersistenceCallbacks()
        cb.context = contextPtr
        cb.release_fn = { context in
            guard let context else { return }
            Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).release()
        }
        cb.on_changeset_begin_fn = changesetBeginCallback
        cb.on_changeset_end_fn = changesetEndCallback
        cb.on_persist_address_balances_fn = persistAddressBalancesCallback
        cb.on_persist_wallet_changeset_fn = persistWalletChangesetCallback
        cb.on_persist_sync_state_fn = persistSyncStateCallback
        // `on_persist_wallet_root_xpub_fn` intentionally unassigned.
        // Root xpub is redundant with `wallet_id` for identity /
        // verification; Rust-side will stop requiring it once the
        // upstream rust-dashcore PR lands.
        cb.on_persist_account_registrations_fn = persistAccountRegistrationsCallback
        cb.on_load_wallet_list_fn = loadWalletListCallback
        cb.on_load_wallet_list_free_fn = loadWalletListFreeCallback
        cb.on_persist_wallet_metadata_fn = persistWalletMetadataCallback
        cb.on_persist_account_address_pools_fn = persistAccountAddressPoolsCallback
        cb.on_persist_identities_fn = persistIdentitiesCallback
        cb.on_persist_identity_keys_fn = persistIdentityKeysCallback
        cb.on_persist_token_balances_fn = persistTokenBalancesCallback
        cb.on_persist_contacts_fn = persistContactsCallback
        cb.on_persist_shielded_notes_fn = persistShieldedNotesCallback
        cb.on_persist_shielded_nullifiers_spent_fn = persistShieldedNullifiersSpentCallback
        cb.on_persist_shielded_outgoing_notes_fn = persistShieldedOutgoingNotesCallback
        cb.on_persist_shielded_synced_indices_fn = persistShieldedSyncedIndicesCallback
        cb.on_persist_shielded_activity_fn = persistShieldedActivityCallback
        cb.on_load_shielded_notes_fn = loadShieldedNotesCallback
        cb.on_load_shielded_notes_free_fn = loadShieldedNotesFreeCallback
        cb.on_load_shielded_outgoing_notes_fn = loadShieldedOutgoingNotesCallback
        cb.on_load_shielded_outgoing_notes_free_fn = loadShieldedOutgoingNotesFreeCallback
        cb.on_load_shielded_sync_states_fn = loadShieldedSyncStatesCallback
        cb.on_load_shielded_sync_states_free_fn = loadShieldedSyncStatesFreeCallback
        cb.on_load_shielded_activity_fn = loadShieldedActivityCallback
        cb.on_load_shielded_activity_free_fn = loadShieldedActivityFreeCallback
        cb.on_persist_shielded_viewing_keys_fn = persistShieldedViewingKeysCallback
        cb.on_load_shielded_viewing_keys_fn = loadShieldedViewingKeysCallback
        cb.on_load_shielded_viewing_keys_free_fn = loadShieldedViewingKeysFreeCallback
        cb.on_persist_asset_locks_fn = persistAssetLocksCallback
        cb.on_persist_invitations_fn = persistInvitationsCallback
        cb.on_get_core_tx_record_fn = getCoreTxRecordCallback
        cb.on_get_core_tx_record_free_fn = getCoreTxRecordFreeCallback
        cb.on_list_wallet_core_txids_fn = listWalletCoreTxidsCallback
        cb.on_list_wallet_core_txids_free_fn = listWalletCoreTxidsFreeCallback
        cb.on_persist_dashpay_payments_fn = persistDashpayPaymentsCallback
        return cb
    }

    // MARK: - Changeset atomicity

    /// Opens a persistence round. Paired with
    /// [`endChangeset(walletId:success:)`]. Every per-kind handler
    /// (`persistIdentities`, `persistIdentityKeys`,
    /// `persistAccountChangeset`, …) fires between begin and end and
    /// only mutates `backgroundContext`; `save()` happens at the end.
    ///
    /// Beyond the tag, this builds the round's insert index (see
    /// `roundIndex`) — `ModelContext`'s pending-change buffer already
    /// gives us the batching we need.
    func beginChangeset(walletId: Data) {
        onQueue {
            self.inChangeset = true
            self.assetLockRowBeforeRound = [:]
            self.assetLockUpsertsInRound = [:]
            self.roundUtxoCreditVerdicts = [:]
            self.roundUtxoCreditTally = UtxoCreditVerdictTally()
            self.roundOutdatedClaims = []
            self.roundMissedACoin = false
            SDKLogger.event(
                "persistence_changeset_started",
                category: .persistence,
                fields: ["wallet_reference": .reference(walletId)]
            )
            // The index's O(1) lookups are only equivalent to the plain
            // pending-changes fetch when the index and the store
            // partition the rows between them: index = this round's
            // inserts, store = everything saved. A context that is
            // already dirty here (an out-of-round writer whose `save()`
            // threw and left its staged rows behind) breaks that
            // partition — such a row is in neither source — so the
            // round runs unindexed and the lookup helpers fall back to
            // the exact pre-index fetch, pending changes included.
            if backgroundContext.hasChanges {
                SDKLogger.event(
                    "persistence_round_index_disabled",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "reason": .publicText("dirty_context_at_round_start"),
                        "wallet_reference": .reference(walletId),
                    ]
                )
                self.roundIndex = nil
            } else {
                self.roundIndex = ChangesetRoundIndex()
            }
            self.roundAdvancedFinalityBoundary = false
        }
    }

    /// Closes a persistence round. Commits all per-kind writes
    /// accumulated in `backgroundContext` since the matching
    /// `beginChangeset` in one `save()` (success path), or discards
    /// them via `rollback()` (failure path — any per-kind callback
    /// returned non-zero).
    ///
    /// One fsync per Rust `store()` round instead of one per per-
    /// kind callback, and the whole round is atomic from SwiftData's
    /// perspective: a crash between callbacks leaves the store in
    /// its pre-round state rather than half-applied.
    /// Returns `true` iff the round's staged writes were durably committed
    /// (`success && save()` succeeded). A `false` return — a per-kind failure,
    /// or a `save()` that threw and was rolled back — is forwarded to Rust via
    /// the C shim so `store()` reports a persistence failure instead of
    /// silently advancing its in-memory state (pending queues, cleared drain
    /// entries, ignored-sender deltas) against writes that never reached disk.
    ///
    /// With `success == false` it always returns `false` (nothing was
    /// committed), and the rollback always completes: `rollback()` cannot
    /// fail, and every write of the round is staged in `backgroundContext`
    /// (deferred drains run only after a commit). The C shim therefore
    /// reports a rollback as done (`0`), so Rust keeps the classification
    /// the failing callback gave; a nonzero answer to a rollback would mean
    /// the round's disposition is unknown, which Rust escalates to fatal.
    @discardableResult
    func endChangeset(walletId: Data, success: Bool) -> Bool {
        onQueue {
            // Clear the flag before draining deferred backfills so each one's
            // save() lands cleanly outside the round; `drainDeferredBackfills`
            // is guarded on `!inChangeset`, so the ordering inside this `defer`
            // (clear, then drain) is load-bearing. The round index dies here
            // on both paths — after the commit its entries are ordinary saved
            // rows the store fetch finds on its own, and after a rollback the
            // context has un-inserted every one of them.
            var committed = false
            defer {
                if self.roundUtxoCreditTally.total > 0 {
                    // Counts only: the outpoints themselves are wallet
                    // history and never leave the store.
                    SDKLogger.event(
                        "persistence_txo_credit_verdicts",
                        category: .persistence,
                        fields: [
                            "already_spent_count": .integer(Int64(self.roundUtxoCreditTally.alreadySpent)),
                            "doomed_count": .integer(Int64(self.roundUtxoCreditTally.doomed)),
                            "observed_spent_count": .integer(Int64(self.roundUtxoCreditTally.observedSpent)),
                            "round_success": .boolean(success),
                            "uncredited_count": .integer(Int64(self.roundUtxoCreditTally.uncredited)),
                            "wallet_reference": .reference(walletId),
                        ]
                    )
                }
                self.roundUtxoCreditVerdicts = [:]
                self.roundUtxoCreditTally = UtxoCreditVerdictTally()
                self.roundOutdatedClaims = []
                self.roundIndex = nil
                self.roundResetCoreAddressRows = [:]
                self.roundResetAccountKeys = []
                self.roundAdvancedFinalityBoundary = false
                self.assetLockRowBeforeRound = [:]
                self.assetLockUpsertsInRound = [:]
                self.inChangeset = false
                self.drainDeferredProfileRowDeletes(walletId: walletId, committed: committed)
                self.drainDeferredIdentityRowDeletes(walletId: walletId, committed: committed)
                self.drainDeferredBackfills()
            }
            if success {
                // Stage payment groups parked on a mid-round missing owner
                // BEFORE the round's single save — by now every identity
                // insert the round staged is visible to the fetch. A group
                // whose owner is STILL unresolvable fails the whole round:
                // committing the rest while dropping payment rows would
                // report success for a lossy persist, and Rust would keep
                // in-memory payment state that never reached disk — the
                // exact invariant `record_dashpay_payment`'s rollback
                // protects. No second save after the commit: the round
                // stays one atomic transaction.
                let parked = deferredPaymentUpserts
                deferredPaymentUpserts.removeAll()
                for entry in parked where !stageDashpayPaymentUpserts(
                    ownerIdentityId: entry.ownerIdentityId,
                    payments: entry.payments
                ) {
                    SDKLogger.event(
                        "persistence_changeset_failed",
                        category: .persistence,
                        severity: .error,
                        fields: [
                            "identity_reference": .reference(entry.ownerIdentityId),
                            "payment_count": .integer(Int64(entry.payments.count)),
                            "reason": .publicText("payment_owner_missing"),
                            "wallet_reference": .reference(walletId),
                        ]
                    )
                    backgroundContext.rollback()
                    return false
                }
                // The round's one collector pass: after every account slice
                // and every sweep, on the boundary the round's own writes
                // left on the wallet row — see
                // `collectFinalizedSweptTombstones` for why not earlier.
                if roundAdvancedFinalityBoundary {
                    collectFinalizedSweptTombstones(walletId: walletId)
                }
                for claim in roundOutdatedClaims where !claim.isDeleted && Self.isDetached(claim) {
                    backgroundContext.delete(claim)
                }
                deleteResetCoreAddressRows()
                do {
                    try backgroundContext.save()
                    committed = true
                    committedRoundGeneration &+= 1
                    SDKLogger.event(
                        "persistence_changeset_committed",
                        category: .persistence,
                        fields: ["wallet_reference": .reference(walletId)]
                    )
                    return true
                } catch {
                    // The context still has the pending changes on
                    // its dirty list after a failed save; drop them so
                    // the next round starts clean. SQLite's WAL will
                    // only have committed data prior to this save, so
                    // the user-visible store is consistent — but the
                    // round did NOT commit, so report failure upward.
                    SDKLogger.event(
                        "persistence_changeset_failed",
                        category: .persistence,
                        severity: .error,
                        fields: [
                            "reason": .publicText("save_failed"),
                            "wallet_reference": .reference(walletId),
                        ],
                        error: error
                    )
                    backgroundContext.rollback()
                    return false
                }
            } else {
                backgroundContext.rollback()
                // Parked rows from the failed round die with it: the Rust
                // side rolled its in-memory entries back too, so persisting
                // them later would fabricate history.
                deferredPaymentUpserts.removeAll()
                SDKLogger.event(
                    "persistence_changeset_rolled_back",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "reason": .publicText("upstream_callback_failed"),
                        "wallet_reference": .reference(walletId),
                    ]
                )
                return false
            }
        }
    }

    /// Run any breadcrumb backfills that were parked while a changeset
    /// round was open. Must be called on `serialQueue` with `inChangeset`
    /// already cleared so each `backfillCore` mutates + saves cleanly on
    /// its own. Draining after the round's own `save()`/`rollback()` keeps
    /// the backfill's writes out of the round's transaction.
    private func drainDeferredBackfills() {
        guard !inChangeset, !deferredBackfills.isEmpty else { return }
        let pending = deferredBackfills
        deferredBackfills.removeAll()
        for request in pending {
            _ = backfillCore(walletId: request.walletId, items: request.items)
        }
    }

    /// Delete the identities the round parked in
    /// `deferredIdentityRowDeletes`, each children first in saves of its own,
    /// when the round committed; drop the list when it did not. Must be
    /// called on `serialQueue` with `inChangeset` already cleared.
    ///
    /// A failure here leaves the identity's row, which the round already
    /// unlinked from its wallet, so no wallet restores it. The round stays
    /// committed: Rust has removed the identity already, and the host's own
    /// row delete after the removal call takes the leftover row.
    private func drainDeferredIdentityRowDeletes(walletId: Data, committed: Bool) {
        guard !deferredIdentityRowDeletes.isEmpty else { return }
        let pending = deferredIdentityRowDeletes
        deferredIdentityRowDeletes.removeAll()
        guard committed else { return }
        for identityId in pending {
            do {
                try PersistentIdentity.deleteChildrenFirst(
                    identityId: identityId, in: backgroundContext)
            } catch {
                SDKLogger.event(
                    "persistence_identity_row_delete_failed",
                    category: .persistence,
                    severity: .error,
                    fields: [
                        "identity_reference": .reference(identityId),
                        "wallet_reference": .reference(walletId),
                    ],
                    error: error
                )
            }
        }
    }

    /// Delete the profile rows the round emptied, when it committed. A failure
    /// leaves the empty row, which reads as no profile. The deletes are staged
    /// in a context of their own, dropped with them when the save fails: they
    /// must never be pending in `backgroundContext`, whose next `rollback()`
    /// would end the app. Must be called on `serialQueue` with `inChangeset`
    /// already cleared.
    private func drainDeferredProfileRowDeletes(walletId: Data, committed: Bool) {
        let pending = deferredProfileRowDeletes
        deferredProfileRowDeletes.removeAll()
        guard committed, !pending.isEmpty else { return }
        let context = ModelContext(modelContainer)
        context.autosaveEnabled = false
        do {
            for identityId in pending {
                let descriptor = FetchDescriptor<PersistentIdentity>(
                    predicate: #Predicate { $0.identityId == identityId })
                // Not one that was written again later in the round.
                if let profile = try modelFetcher.fetch(descriptor, in: context).first?.dashpayProfile,
                   profile.hasNoFields, profile.publishesNoAddress {
                    context.delete(profile)
                }
            }
            try context.save()
        } catch {
            SDKLogger.event(
                "persistence_profile_row_delete_failed",
                category: .persistence,
                severity: .error,
                fields: ["wallet_reference": .reference(walletId)],
                error: error
            )
        }
    }

    // MARK: - Identity scalar persistence

    /// Upsert / remove rows from `PersistentIdentity` in response to
    /// an `IdentityChangeSet` forwarded by the Rust side.
    ///
    /// Mapping:
    /// - Each `upsert.identity_id` gets an upsert on
    ///   `PersistentIdentity` keyed by that unique column.
    /// - Each `removed` id drops the matching row and its children; inside a
    ///   round they go right after the round's save (see
    ///   `deferredIdentityRowDeletes`).
    ///
    /// Public keys are written by `persistIdentityKeys` on a paired
    /// callback; this path only touches the identity row itself.
    /// Both callbacks run under the same Rust-side wallet lock so
    /// the two-step apply is atomic from Swift's perspective.
    ///
    /// Primary-identity selection and the gap-limit scan watermark
    /// were dropped from the Rust side — the former moved to the UI
    /// layer, the latter is now derived from
    /// `IdentityManager.highestRegistrationIndex(...)` at read time.
    @discardableResult
    func persistIdentities(
        walletId: Data,
        upserts: [IdentityEntrySnapshot],
        removed: [Data]
    ) -> Bool {
        onQueue {
        do {
        for entry in upserts {
            let identityId = entry.identityId
            let descriptor = FetchDescriptor<PersistentIdentity>(
                predicate: #Predicate { $0.identityId == identityId }
            )
            let row: PersistentIdentity
            if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                row = existing
            } else {
                // Resolve the network from the owning wallet row.
                // `persistWalletMetadata` always fires before the
                // first `persistIdentities` call for a new wallet, so
                // the row's network is populated by now; if for some
                // reason the lookup comes up empty, fall back to
                // `.testnet` so we never block the write path on a
                // missing network column (the CreateIdentity flow
                // restamps the network on return anyway).
                let networkWalletId = entry.walletId ?? walletId
                let network = try walletNetworkChecked(walletId: networkWalletId) ?? .testnet
                // `isLocal` = "this identity is yours or tracked
                // here": wallet-derived identities are ALWAYS local
                // (promoted below once the wallet linkage attaches)
                // and manual adds (LoadIdentityView et al.) mark
                // their own rows local. Only incidental rows —
                // observed foreign identities materialized by sync —
                // stay `false`. Seed `false` at creation; the
                // wallet-attach below promotes wallet-owned rows,
                // and NOTHING ever demotes (sync must not erase a
                // user's manual mark, and losing a wallet link
                // doesn't un-track an identity).
                row = PersistentIdentity(
                    identityId: entry.identityId,
                    balance: Int64(bitPattern: entry.balance),
                    revision: Int64(bitPattern: entry.revision),
                    isLocal: false,
                    network: network
                )
                backgroundContext.insert(row)
                // Back-fill any contracts in the local store that
                // already name this identity as their owner. Runs on
                // the background context — `ContractIdentityLinker`
                // is context-agnostic and isolation-free for exactly
                // this reason. The atomic save at `endChangeset`
                // persists the relationship.
                ContractIdentityLinker.linkIdentityToOwnedContracts(
                    identity: row,
                    modelContext: backgroundContext
                )
            }
            // Scalars that ride every upsert — Rust guarantees
            // monotonic revision + paired balance/revision updates
            // by the merge gate in `IdentityChangeSet::merge`, so
            // overwriting unconditionally here is safe.
            row.balance = Int64(bitPattern: entry.balance)
            row.revision = Int64(bitPattern: entry.revision)
            // Only write the index when the snapshot actually carries
            // one (wallet-owned identities). Out-of-wallet entries
            // arrive with `nil` — leave the existing column untouched
            // rather than overwriting with the placeholder `0`, which
            // would collide with a real wallet-owned identity at
            // index 0 if the row were ever rebound.
            if let idx = entry.identityIndex {
                row.identityIndex = idx
            }
            if let label = entry.label {
                row.alias = label
            }
            row.lastUpdated = Date()

            // Reconcile the DPNS-label cache against Rust's canonical
            // last-write-wins identity snapshot. A missing label is no longer
            // owned. Untracked cache-only rows can be deleted; marketplace
            // rows are retained with `isOwned == false` so their sale/transfer
            // history remains available.
            try upsertDPNSNames(
                identityRow: row,
                names: entry.dpnsNames
            )

            // Upsert the DashPay profile cache for this identity.
            //
            // Gated on `entry.dashpayProfile != nil` — a `nil`
            // snapshot mirrors the FFI's
            // `dashpay_profile_present == false`: "no update", which
            // leaves any existing row intact. One the wallet keeps no
            // more arrives as `dashpayProfileRemoved`, and its row
            // goes, or a later load would hand it back to Rust.
            if let profile = entry.dashpayProfile {
                try upsertDashpayProfile(identityRow: row, profile: profile)
            } else if entry.dashpayProfileRemoved {
                try removeDashpayProfile(identityRow: row)
            }

            // Upsert the cached contact-profile rows for this identity.
            //
            // One row per contact (keyed by `(owner, contact)`), distinct
            // from the own-profile upsert above. Rust emits a row for every
            // contact it has cached for this identity — present ones upsert,
            // confirmed-absent ones (`is_present == false`) delete. A
            // contact simply MISSING from this flush is "no update" (not a
            // delete). An empty array leaves any existing rows intact.
            if !entry.contactProfiles.isEmpty {
                try upsertDashpayContactProfiles(
                    identityRow: row,
                    profiles: entry.contactProfiles
                )
            }

            // Attach the identity to its owning `PersistentWallet`
            // via the relationship — the sole wallet-side
            // association on the row (`deleteRule: .nullify` on the
            // inverse nulls it if the wallet row is removed).
            //
            // Owner resolution: prefer the per-entry `walletId`;
            // an entry with no `walletId` but a real
            // `identityIndex` is wallet-derived and falls back to
            // the scope wallet (the "create new identity" corner
            // case). An entry with NEITHER is an out-of-wallet
            // (observed) identity — `add_out_of_wallet_identity`
            // emits that shape — and must NOT inherit the scope
            // wallet: the old unconditional fallback mislinked
            // observed identities to whatever wallet's changeset
            // carried them.
            let ownerWalletId: Data? =
                entry.walletId ?? (entry.identityIndex != nil ? walletId : nil)
            if let ownerWallet = try fetchWalletForLink(walletId: ownerWalletId) {
                row.wallet = ownerWallet
                // Things from the wallet are always local — promote.
                // One-way: no path ever writes `false` over a `true`.
                row.isLocal = true
            } else if let declaredOwnerId = ownerWalletId {
                // Declared owner didn't resolve (e.g. its wallet row
                // is absent on this handler's network scope). Keep
                // the existing link only when it already points at
                // that declared owner; a link to any OTHER wallet
                // contradicts the entry's declared ownership and is
                // cleared.
                if row.wallet?.walletId != declaredOwnerId {
                    row.wallet = nil
                }
            } else if row.wallet?.walletId == walletId {
                // A genuinely out-of-wallet entry unlinks ONLY a
                // relationship to this changeset's scope wallet —
                // the one the old fallback could have fabricated.
                // "Out-of-wallet" is relative to the emitting Rust
                // manager: wallet A resolving wallet B's identity
                // via `load_identity_by_dpns_name` emits the
                // nil/nil shape from A's manager, and the row is
                // globally keyed by identityId, so wallet B's valid
                // relationship must survive.
                row.wallet = nil
            }
        }

        for identityId in removed {
            let descriptor = FetchDescriptor<PersistentIdentity>(
                predicate: #Predicate { $0.identityId == identityId }
            )
            // A failed fetch fails the changeset rather than reading as an
            // absent row, which would strand the identity and its sidecar.
            if inChangeset {
                // Unlinked in the round, deleted after its save; see
                // `deferredIdentityRowDeletes`.
                if let existing = try backgroundContext.fetch(descriptor).first {
                    existing.wallet = nil
                }
                deferredIdentityRowDeletes.append(identityId)
            } else if let existing = try backgroundContext.fetch(descriptor).first {
                try PersistentDashpayPaymentAddresses.removeOwned(in: backgroundContext,
                    networkRaw: existing.networkRaw, ownerIdentityId: identityId)
                backgroundContext.delete(existing)
            }
        }

        // No save() — bracketed by changesetBegin/End.
        return true
        } catch {
            SDKLogger.event("persistence_identities_failed", category: .persistence,
                severity: .error, error: error)
            return false
        }
        }  // onQueue
    }

    /// Upsert a `PersistentDPNSName` row for every label the FFI
    /// identity entry carried. Rows are keyed on
    /// `(networkRaw, normalizedParentDomainName, normalizedLabel, identity)`,
    /// matching `PersistentDPNSName`'s `#Unique` declaration. Only this
    /// identity's rows are read or written: another identity's row of the
    /// same name, owned or kept as history, is that identity's to update.
    ///
    /// The FFI `IdentityEntryFFI.dpns_names` array carries only the
    /// display label today; the parent domain defaults to `"dash"`
    /// (the only top-level DPNS domain on Dash Platform), and the
    /// normalized forms are derived via
    /// `PersistentDPNSName.normalize(_:)` on insert. If/when the FFI
    /// is extended to carry the parent domain, this site's defaults
    /// become the fallback path.
    ///
    /// The carried list is canonical for current ownership on the identity
    /// row's network; rows of other networks are not touched. Missing
    /// cache-only rows are pruned. Missing marketplace-tracked rows survive as
    /// history but are marked `isOwned == false` so owned-name queries and UI
    /// selection cannot surface them.
    ///
    /// Assumes it's already running on `serialQueue` — only called
    /// from inside `persistIdentities`'s `onQueue` body.
    private func upsertDPNSNames(
        identityRow: PersistentIdentity,
        names: [(label: String, acquiredAt: UInt64)]
    ) throws {
        let networkRaw = identityRow.networkRaw
        // DPNS today exposes only the "dash" top-level domain. If the
        // FFI ever forwards a different parent, the model carries it
        // through verbatim — for now we stamp the universal default.
        let parentDomainName = "dash"
        let normalizedParentDomainName = PersistentDPNSName.normalize(parentDomainName)
        let canonicalLabels = Set(names.map { PersistentDPNSName.normalize($0.label) })
        let identityId = identityRow.identityId
        // The snapshot carries this network's names only, so the sweep reads
        // only this network's rows: a row another network stored for the same
        // identity row is not described by it and is left alone.
        let ownedRowsDescriptor = FetchDescriptor<PersistentDPNSName>(
            predicate: #Predicate {
                $0.identity.identityId == identityId && $0.networkRaw == networkRaw
            }
        )
        let previouslyAssociatedRows = try modelFetcher.fetch(ownedRowsDescriptor, in: backgroundContext)

        let pickedLabel = identityRow.mainDpnsName.map(PersistentDPNSName.normalize)
        for row in previouslyAssociatedRows
        where !canonicalLabels.contains(row.normalizedLabel) {
            if row.documentIdBase58 == nil && row.normalizedLabel != pickedLabel {
                // No marketplace history is attached, so this is only a stale
                // label-cache row and can be removed entirely. The picked
                // name's row stays, marked not owned, so readers can tell a
                // departed pick from an identity that has no rows yet.
                backgroundContext.delete(row)
            } else if row.isOwned {
                // Only the departure itself is a change: a row already
                // retained as not owned is left untouched by every later
                // snapshot that omits it, so it is not re-dirtied each time.
                row.isOwned = false
                row.lastUpdated = Date()
            }
        }

        for entry in names {
            let normalizedLabel = PersistentDPNSName.normalize(entry.label)
            let descriptor = FetchDescriptor<PersistentDPNSName>(
                predicate: #Predicate {
                    $0.networkRaw == networkRaw
                        && $0.normalizedParentDomainName == normalizedParentDomainName
                        && $0.normalizedLabel == normalizedLabel
                        && $0.identity.identityId == identityId
                }
            )
            if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                existing.isOwned = true
                // Refresh the timestamp if the FFI now carries a
                // non-zero value. Don't clobber a real timestamp
                // with a `0` placeholder — `acquired_at` is sticky
                // once set.
                if entry.acquiredAt != 0 && existing.acquiredAt != entry.acquiredAt {
                    existing.acquiredAt = entry.acquiredAt
                    existing.lastUpdated = Date()
                }
                // Refresh the display label too — a later flush may
                // carry a corrected casing for the same normalized
                // form (e.g. originally synced as "alice" then
                // re-synced as "Alice"). The normalized index column
                // doesn't change, so the unique constraint holds.
                if existing.label != entry.label {
                    existing.label = entry.label
                    existing.lastUpdated = Date()
                }
            } else {
                let row = PersistentDPNSName(
                    identity: identityRow,
                    label: entry.label,
                    parentDomainName: parentDomainName,
                    acquiredAt: entry.acquiredAt
                )
                backgroundContext.insert(row)
            }
        }

        // `mainDpnsName` is the user's pick and is never rewritten here: a
        // snapshot can be momentarily incomplete (a cold start adds names
        // before the in-memory list is whole), and resetting the pick on
        // one lost it for good. Readers skip a pick that is no longer owned
        // — see `PersistentIdentity.displayName`.
        //
        // A pick the snapshot omits and that has no row on this identity
        // (stored before rows existed) gets a not-owned row, so the
        // omission is recorded instead of the pick being trusted as
        // unhydrated. A later snapshot carrying the name owns the row again.
        if let pick = identityRow.mainDpnsName, !pick.isEmpty,
           let pickedLabel, !canonicalLabels.contains(pickedLabel) {
            let pickDescriptor = FetchDescriptor<PersistentDPNSName>(
                predicate: #Predicate {
                    $0.networkRaw == networkRaw
                        && $0.normalizedParentDomainName == normalizedParentDomainName
                        && $0.normalizedLabel == pickedLabel
                        && $0.identity.identityId == identityId
                }
            )
            if try modelFetcher.fetch(pickDescriptor, in: backgroundContext).isEmpty {
                let row = PersistentDPNSName(
                    identity: identityRow,
                    label: pick,
                    parentDomainName: parentDomainName
                )
                row.isOwned = false
                backgroundContext.insert(row)
            }
        }

        // The SDK's own display cache: kept on an owned name, including when
        // it was never set (a pick alone does not fill it).
        let fallbackLabel = names.first?.label
        if identityRow.dpnsName.map({ !canonicalLabels.contains(PersistentDPNSName.normalize($0)) }) ?? true {
            identityRow.dpnsName = fallbackLabel
        }
    }

    /// Upsert the at-most-one `PersistentDashpayProfile` row for an
    /// identity. Idempotent on repeated flushes: an existing row is
    /// refreshed in place rather than replaced, so SwiftUI views
    /// observing it via `@Query` see field-level updates rather than
    /// row-replacement churn.
    ///
    /// The DashPay contract guarantees one `profile` document per
    /// `ownerId`, so we never have to disambiguate multiple rows for
    /// the same identity — `identityRow.dashpayProfile` is either
    /// already present (refresh) or absent (insert).
    ///
    /// Runs on `serialQueue` — only called from inside
    /// `persistIdentities`'s `onQueue` body.
    private func upsertDashpayProfile(
        identityRow: PersistentIdentity,
        profile: DashpayProfileSnapshot
    ) throws {
        if let existing = identityRow.dashpayProfile {
            // Field-level refresh. Every column is overwritten on
            // every flush — the FFI snapshot is authoritative for
            // the profile document's contents (the underlying
            // `IdentityEntry::dashpay_profile` is a whole-document
            // `Some(_)` payload, not a partial diff). Fields the
            // sender omitted come through as `nil` here too, so
            // setting them to nil mirrors the on-Platform state.
            existing.displayName = profile.displayName
            existing.bio = profile.bio
            existing.publicMessage = profile.publicMessage
            existing.avatarUrl = profile.avatarUrl
            existing.avatarHash = profile.avatarHash
            existing.avatarFingerprint = profile.avatarFingerprint
            existing.lastUpdated = Date()
        } else {
            let row = PersistentDashpayProfile(
                identity: identityRow,
                displayName: profile.displayName,
                publicMessage: profile.publicMessage,
                bio: profile.bio,
                avatarUrl: profile.avatarUrl,
                avatarHash: profile.avatarHash,
                avatarFingerprint: profile.avatarFingerprint
            )
            backgroundContext.insert(row)
            // SwiftData populates the inverse `dashpayProfile`
            // pointer from the `inverse:` declaration on
            // `PersistentIdentity.dashpayProfile`, so we don't need
            // to assign `identityRow.dashpayProfile = row` here.
        }
        try PersistentDashpayPaymentAddresses.replace(in: backgroundContext,
            networkRaw: identityRow.networkRaw, ownerIdentityId: identityRow.identityId,
            profileIdentityId: identityRow.identityId, core: profile.corePaymentAddress,
            platform: profile.platformPaymentAddress, shielded: profile.shieldedAddress, fetcher: modelFetcher)
    }

    /// Empty the identity's own profile row, delete its payment addresses, and
    /// park the row's own delete for after the round's save (see
    /// `deferredProfileRowDeletes`). A no-op when none is stored. Runs on
    /// `serialQueue`, like the upsert.
    private func removeDashpayProfile(identityRow: PersistentIdentity) throws {
        try PersistentDashpayPaymentAddresses.replace(in: backgroundContext,
            networkRaw: identityRow.networkRaw, ownerIdentityId: identityRow.identityId,
            profileIdentityId: identityRow.identityId, core: nil, platform: nil, shielded: nil, fetcher: modelFetcher)
        guard let existing = identityRow.dashpayProfile else { return }
        existing.displayName = nil
        existing.bio = nil
        existing.publicMessage = nil
        existing.avatarUrl = nil
        existing.avatarHash = nil
        existing.avatarFingerprint = nil
        existing.lastUpdated = Date()
        deferredProfileRowDeletes.append(identityRow.identityId)
    }

    /// Upsert one `PersistentDashpayContactProfile` row per cached
    /// **contact** profile snapshot — keyed by `(networkRaw,
    /// ownerIdentityId, contactIdentityId)`. Idempotent on repeated
    /// flushes: an existing row is refreshed in place so SwiftUI views
    /// observing it via `@Query` see field-level updates rather than
    /// row-replacement churn.
    ///
    /// Full-REPLACE per contact, mirroring the Rust cache-write
    /// semantics (§4.7): each fetched profile is the authoritative
    /// *complete* state for that contact, so every column is overwritten
    /// — a contact who *removes* their `avatarUrl` must not keep showing
    /// a stale avatar. This is the same field-level overwrite the
    /// own-profile `upsertDashpayProfile` does, just per contact.
    ///
    /// A contact NOT in this flush keeps its existing row (Rust emits a row
    /// for every contact it has cached for the identity, so a missing one is
    /// "no update"). A contact present in the flush as a `isPresent == false`
    /// tombstone is DELETED — that's a contact who removed their on-chain
    /// profile, and the stale name/avatar must not survive. The cache cannot
    /// grow duplicate rows for the same contact because of the `#Unique`
    /// compound key.
    ///
    /// Runs on `serialQueue` — only called from inside
    /// `persistIdentities`'s `onQueue` body.
    private func upsertDashpayContactProfiles(
        identityRow: PersistentIdentity,
        profiles: [ContactProfileSnapshot]
    ) throws {
        let ownerIdentityId = identityRow.identityId
        for profile in profiles {
            let contactIdentityId = profile.contactIdentityId
            let descriptor = FetchDescriptor<PersistentDashpayContactProfile>(
                predicate: PersistentDashpayContactProfile.predicate(
                    ownerIdentityId: ownerIdentityId,
                    contactIdentityId: contactIdentityId
                )
            )
            guard profile.isPresent else {
                try PersistentDashpayPaymentAddresses.replace(in: backgroundContext,
                    networkRaw: identityRow.networkRaw, ownerIdentityId: ownerIdentityId,
                    profileIdentityId: contactIdentityId, core: nil, platform: nil, shielded: nil, fetcher: modelFetcher)
                // Confirmed-absent: delete the stale row if one exists; a
                // never-persisted contact is a no-op.
                if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                    backgroundContext.delete(existing)
                }
                continue
            }
            if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                existing.displayName = profile.displayName
                existing.bio = profile.bio
                existing.publicMessage = profile.publicMessage
                existing.avatarUrl = profile.avatarUrl
                existing.avatarHash = profile.avatarHash
                existing.avatarFingerprint = profile.avatarFingerprint
                existing.checkedAtMs = profile.checkedAtMs
                existing.lastUpdated = Date()
            } else {
                let row = PersistentDashpayContactProfile(
                    owner: identityRow,
                    contactIdentityId: contactIdentityId,
                    checkedAtMs: profile.checkedAtMs,
                    displayName: profile.displayName,
                    publicMessage: profile.publicMessage,
                    bio: profile.bio,
                    avatarUrl: profile.avatarUrl,
                    avatarHash: profile.avatarHash,
                    avatarFingerprint: profile.avatarFingerprint
                )
                backgroundContext.insert(row)
                // SwiftData populates the inverse `owner.contactProfiles`
                // collection from the `inverse:` declaration on
                // `PersistentIdentity.contactProfiles`.
            }
            try PersistentDashpayPaymentAddresses.replace(in: backgroundContext,
                networkRaw: identityRow.networkRaw, ownerIdentityId: ownerIdentityId,
                profileIdentityId: contactIdentityId, core: profile.corePaymentAddress,
                platform: profile.platformPaymentAddress, shielded: profile.shieldedAddress, fetcher: modelFetcher)
        }
    }

    // MARK: - Identity keys persistence

    /// Upsert / remove rows from `PersistentPublicKey` in response to
    /// an `IdentityKeysChangeSet` forwarded by the Rust side.
    ///
    /// Mapping:
    /// - Each `upsert` is keyed by `(identity_id, key_id)` — the
    ///   same composite the Rust side uses for `BTreeMap` uniqueness.
    /// - Each `removed` pair deletes the matching row.
    ///
    /// Private-key handling: no secret crosses the FFI. Each wallet-derivable
    /// key persists its `(walletId, identityDerivationPath)` breadcrumb so the
    /// signer derives it on demand from the Keychain seed (derive-sign-destroy).
    /// A key already materialized by another path keeps / adopts its existing
    /// `privateKeyKeychainIdentifier`; a genuinely watch-only key has neither.
    func persistIdentityKeys(
        walletId: Data,
        upserts: [IdentityKeyEntrySnapshot],
        removed: [(identityId: Data, keyId: UInt32)]
    ) throws {
        try onQueue {
        for entry in upserts {
            // PersistentPublicKey is keyed on (identity, keyId) via
            // its parent relationship; fetch by keyId + identityId
            // (stored as base58 string on the row).
            let targetKeyId = Int32(bitPattern: entry.keyId)
            let identityHex = entry.identityId.toBase58String()
            let descriptor = FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate {
                    $0.keyId == targetKeyId && $0.identityId == identityHex
                }
            )
            // Project the snapshot's ContractBounds enum into the
            // three columns `PersistentPublicKey` uses:
            //   * `contractBoundsIds`: `[boundId]` (or nil)
            //   * `contractBoundsDocumentTypeName`: non-nil iff the
            //     bound was `.singleContractDocumentType`
            //   * `contractBoundsKind`: the FFI discriminant
            // Keeping all three lets the SwiftData row round-trip
            // every variant verbatim. The kind is what separates
            // `.contractGroup` from `.singleContract`: both carry a
            // bare id, so a store that only had the first two columns
            // restored a group bound as unbounded. Legacy rows
            // written before the column exists leave it `nil` and
            // keep the old inference.
            let snapshotBoundsIds: [Data]?
            let snapshotBoundsDocType: String?
            let snapshotBoundsKind: Int
            switch entry.contractBounds {
            case .some(.singleContract(let id)):
                snapshotBoundsIds = [id]
                snapshotBoundsDocType = nil
                snapshotBoundsKind = 1
            case .some(.singleContractDocumentType(let id, let name)):
                snapshotBoundsIds = [id]
                snapshotBoundsDocType = name
                snapshotBoundsKind = 2
            case .some(.contractGroup(let id)):
                snapshotBoundsIds = [id]
                snapshotBoundsDocType = nil
                snapshotBoundsKind = 3
            case .none:
                snapshotBoundsIds = nil
                snapshotBoundsDocType = nil
                snapshotBoundsKind = 0
            }

            let row: PersistentPublicKey
            // Update the row linked to its identity, found through the parent
            // whatever identity string it carries: an older refresh or Load
            // Identity could leave an unlinked row with the same key id behind
            // (or tag the linked one with the hex id), and updating the
            // unlinked one would leave the row the screens and cold restore
            // read stale. Only without a linked row fall back to the string
            // lookup. A failed lookup is not "no row": inserting then could
            // add a second row for the key, and skipping the upsert would let
            // the round commit without it. Throw instead, so the callback
            // fails the round and the changeset is rolled back.
            let identityIdData = entry.identityId
            let parentDescriptor = FetchDescriptor<PersistentIdentity>(
                predicate: #Predicate { $0.identityId == identityIdData }
            )
            let parent = try modelFetcher.fetch(parentDescriptor, in: backgroundContext).first
            if let linked = parent?.publicKeys.first(where: { $0.keyId == targetKeyId }) {
                row = linked
            } else if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                row = existing
                // An unlinked row for a key its identity has no row for (a
                // reload unlinked it): attach it, so the key screens and cold
                // restore, which read the identity's keys, see it.
                if let parent, existing.identity == nil {
                    existing.identity = parent
                    parent.addPublicKey(existing)
                }
            } else {
                // A discriminant this SDK does not know (a key type, purpose
                // or security level added to the protocol after this build)
                // is skipped, not stored under a substitute: a key stored as
                // ECDSA or as an authentication key would be shown, matched
                // and offered to the signer as something it is not. It is
                // skipped rather than thrown because, unlike a failed lookup,
                // it does not go away on a retry: throwing would fail every
                // round for this wallet until the app is updated. The key is
                // left out, as `toIdentityPublicKey` leaves out a stored row
                // whose type it cannot read.
                guard
                    let purposeEnum = KeyPurpose(rawValue: entry.purpose),
                    let levelEnum = SecurityLevel(rawValue: entry.securityLevel),
                    let keyTypeEnum = KeyType(rawValue: entry.keyType)
                else {
                    SDKLogger.event(
                        "persistence_identity_key_skipped",
                        category: .persistence,
                        severity: .warning,
                        fields: [
                            "identity_reference": .reference(entry.identityId),
                            "key_id": .unsignedInteger(UInt64(entry.keyId)),
                            "key_type": .unsignedInteger(UInt64(entry.keyType)),
                            "purpose": .unsignedInteger(UInt64(entry.purpose)),
                            "security_level": .unsignedInteger(UInt64(entry.securityLevel)),
                            "reason": .publicText("unknown_discriminant"),
                            "wallet_reference": .reference(walletId),
                        ]
                    )
                    continue
                }
                row = PersistentPublicKey(
                    keyId: targetKeyId,
                    purpose: purposeEnum,
                    securityLevel: levelEnum,
                    keyType: keyTypeEnum,
                    publicKeyData: entry.publicKeyData,
                    readOnly: entry.readOnly,
                    disabledAt: entry.disabledAt.map { Int64(bitPattern: $0) },
                    contractBounds: snapshotBoundsIds,
                    contractBoundsDocumentTypeName: snapshotBoundsDocType,
                    contractBoundsKind: snapshotBoundsKind,
                    identityId: identityHex
                )
                backgroundContext.insert(row)
                // Link to the owning identity if we already have the
                // row. (We don't insert a missing parent here —
                // Rust-side ordering guarantees identities apply
                // before keys within the same changeset.)
                if let parent {
                    row.identity = parent
                    parent.addPublicKey(row)
                }
            }
            // Rust is the source of truth for the key's type, purpose and
            // security level too, and they never change for an (identity,
            // key id), so an existing row takes them from the snapshot. This
            // repairs a row an older build stored under a substitute (an
            // ML-DSA-65 key stored as ECDSA secp256k1), which the signer's
            // ML-DSA-65 refusal would otherwise never see. The columns hold
            // `String(rawValue)` of the `UInt8`, as the initializer writes
            // them, so the raw snapshot byte is written even when this SDK
            // cannot name it: the row then reads back as unknown (left out
            // of `toIdentityPublicKey`, shown as "type N") and cold restore
            // hands Rust the byte it sent, instead of keeping a wrong label.
            row.purpose = String(entry.purpose)
            row.securityLevel = String(entry.securityLevel)
            row.keyType = String(entry.keyType)
            // Only an existing row reaches here with an unknown byte: a new
            // one was skipped above.
            if KeyPurpose(rawValue: entry.purpose) == nil
                || SecurityLevel(rawValue: entry.securityLevel) == nil
                || KeyType(rawValue: entry.keyType) == nil
            {
                SDKLogger.event(
                    "persistence_identity_key_unreadable",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "identity_reference": .reference(entry.identityId),
                        "key_id": .unsignedInteger(UInt64(entry.keyId)),
                        "key_type": .unsignedInteger(UInt64(entry.keyType)),
                        "purpose": .unsignedInteger(UInt64(entry.purpose)),
                        "security_level": .unsignedInteger(UInt64(entry.securityLevel)),
                        "reason": .publicText("unknown_discriminant_existing_row"),
                        "wallet_reference": .reference(walletId),
                    ]
                )
            }

            // Refresh mutable fields every upsert.
            row.publicKeyData = entry.publicKeyData
            row.readOnly = entry.readOnly
            row.disabledAt = entry.disabledAt.map { Int64(bitPattern: $0) }
            // Mirror the contract-bounds projection onto an
            // existing row too — Rust is the source of truth on
            // each callback, so the snapshot's bounds (which can
            // change if Drive ever re-emits a key with a different
            // scope) must overwrite any stale value here.
            row.contractBounds = snapshotBoundsIds
            row.contractBoundsDocumentTypeName = snapshotBoundsDocType
            row.contractBoundsKind = snapshotBoundsKind

            // Usage limits (protocol version 14). Rust is the source of
            // truth on every callback, and a key limits update raises a
            // budget / moves an expiry in place, so the row follows the
            // snapshot rather than keeping whatever it held: a key whose
            // budget was just raised must not read back at the old value.
            row.totalBudgetCredits = entry.totalBudget
            row.expiresAtMillis = entry.expiresAt

            // Private-key handling: no secret crosses the FFI. A
            // wallet-derivable key whose private bytes were materialized by
            // another path (e.g. identity registration writes its keychain
            // items directly) adopts that existing keychain account by a
            // public-key-hex lookup — no derivation, no secret loaded — so the
            // legacy fast-path signer lookup and the `hasPrivateKey` marker
            // still work for already-materialized keys. A genuinely watch-only
            // key finds nothing and stays so. Every wallet-derivable key also
            // gets its breadcrumb persisted below, so a freshly discovered key
            // (no keychain item yet) signs by deriving on demand from the seed.
            if entry.derivationIndices != nil,
                row.privateKeyKeychainIdentifier == nil
            {
                if let account = KeychainManager.shared.identityPrivateKeyAccount(
                    publicKeyHex: entry.publicKeyData.toHexString()
                ) {
                    row.privateKeyKeychainIdentifier = account
                }
            }

            // Persist the derivation breadcrumb so the signer can derive this
            // key on demand from the Keychain seed (derive-sign-destroy),
            // independent of whether a scalar was carried this callback. Always
            // overwrite when the key is wallet-derivable so a backfilled value
            // and a freshly-persisted one stay byte-identical. The path is the
            // one Rust gives for the key's type at the slot; a type Rust
            // refuses gets none.
            if let indices = entry.derivationIndices {
                let resolvedWalletId = entry.walletId ?? walletId
                row.walletId = resolvedWalletId
                if let path = try identityKeyDerivationPath(
                    walletId: resolvedWalletId,
                    keyType: entry.keyType,
                    indices: indices
                ) {
                    row.identityDerivationPath = path
                }
            }

            row.lastAccessed = Date()
        }

        for (identityIdBytes, keyId) in removed {
            let targetKeyId = Int32(bitPattern: keyId)
            let identityHex = identityIdBytes.toBase58String()
            let descriptor = FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate {
                    $0.keyId == targetKeyId && $0.identityId == identityHex
                }
            )
            if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                backgroundContext.delete(existing)
            }
        }

        // `walletId` is consumed as the scope fallback when resolving the
        // owning wallet for a carried key, so it's not a dead parameter.
        // No save() — bracketed by changesetBegin/End.
        }  // onQueue
    }

    // MARK: - Token balance persistence

    /// Apply a `TokenBalanceChangeSet` upsert/removal pair to
    /// `PersistentTokenBalance` rows.
    ///
    /// Mapping:
    /// - Each upsert is keyed by `(tokenId, identityId)` — the same
    ///   composite the Rust side uses on its `BTreeMap`. The 32-byte
    ///   token id from Rust is rendered as base58 to match
    ///   `PersistentTokenBalance.tokenId` (string column, the same
    ///   shape the rest of the app uses for token id strings).
    /// - Each removal deletes the matching row.
    ///
    /// Token metadata (name, symbol, decimals) is owned by
    /// `PersistentToken` and joined at read time — we don't replicate
    /// it here. The `PersistentTokenBalance.token` relationship is
    /// linked when the matching `PersistentToken` row exists; a row
    /// stored before its contract links on a later sync round.
    func persistTokenBalances(
        walletId: Data,
        upserts: [TokenBalanceUpsertSnapshot],
        removals: [TokenBalanceRemovalSnapshot]
    ) throws {
        try onQueue {
        // Filled by the first row that lacks the link, so a round looks up
        // the saved tokens of a network, and each identity, once at most.
        var savedTokens: [UInt32: [String: PersistentToken]] = [:]
        var identities: [Data: PersistentIdentity?] = [:]
        for entry in upserts {
            let tokenIdBase58 = entry.tokenId.toBase58String()
            let identityIdData = entry.identityId
            let descriptor = FetchDescriptor<PersistentTokenBalance>(
                predicate: #Predicate {
                    $0.tokenId == tokenIdBase58 && $0.identityId == identityIdData
                }
            )
            // The network a balance row belongs to is this handler's own,
            // or the owning identity's when the handler has none. It is
            // NOT read from `walletId` first: identity sync stores token
            // balances under the all-zero wallet id (the changeset is
            // identity-scoped), which matches no wallet row, so that
            // lookup used to stamp every row `testnet` on every network.
            let knownNetwork = try self.network ?? identityNetwork(identityId: identityIdData)
            let row: PersistentTokenBalance
            if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                row = existing
                // Repair a row stamped before the network was resolved
                // this way; the periodic sync re-upserts every watched
                // balance, so wrongly stamped rows correct themselves.
                // Its token may be another network's, whose contract would
                // take this row with it when deleted: link it again below.
                if let knownNetwork, row.network != knownNetwork {
                    row.network = knownNetwork
                    row.token = nil
                }
            } else {
                row = PersistentTokenBalance(
                    tokenId: tokenIdBase58,
                    identityId: entry.identityId,
                    unsignedBalance: 0,
                    network: try knownNetwork ?? walletNetworkChecked(walletId: walletId) ?? .testnet
                )
                backgroundContext.insert(row)
            }
            row.updateUnsignedBalance(entry.balance)
            row.markAsSynced()
            // Checked on every upsert, not only for a new row: a row stored
            // before its identity or token row links on the next round.
            if row.identity == nil {
                let parent = try identities[identityIdData] ?? PersistentIdentity.fetchThrowing(
                    in: backgroundContext, identityId: identityIdData, using: modelFetcher)
                identities.updateValue(parent, forKey: identityIdData)
                if let parent {
                    row.identity = parent
                }
            }
            if row.token == nil {
                let tokens = try savedTokens[row.networkRaw]
                    ?? savedTokensByCanonicalId(networkRaw: row.networkRaw)
                savedTokens[row.networkRaw] = tokens
                if let token = tokens[tokenIdBase58] {
                    row.token = token
                }
            }
        }

        for entry in removals {
            let tokenIdBase58 = entry.tokenId.toBase58String()
            let identityIdData = entry.identityId
            let descriptor = FetchDescriptor<PersistentTokenBalance>(
                predicate: #Predicate {
                    $0.tokenId == tokenIdBase58 && $0.identityId == identityIdData
                }
            )
            if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                backgroundContext.delete(existing)
            }
        }

        // No save() — bracketed by changesetBegin/End from the Rust
        // store() round.
        }  // onQueue
    }

    /// The tokens saved on `networkRaw`, by the canonical base58 id Platform
    /// knows them under. `PersistentToken.id` is a local row key (contract id
    /// and position), so the canonical id is computed; it is a pure function
    /// of that key and kept in `canonicalTokenIds`. Call on the queue.
    private func savedTokensByCanonicalId(networkRaw: UInt32) throws -> [String: PersistentToken] {
        let descriptor = FetchDescriptor<PersistentToken>(
            predicate: #Predicate { $0.dataContract?.networkRaw == networkRaw }
        )
        var tokens: [String: PersistentToken] = [:]
        for token in try modelFetcher.fetch(descriptor, in: backgroundContext) {
            guard let position = UInt16(exactly: token.position),
                  let canonicalId = canonicalTokenIds[token.id] ?? (try? SDK.canonicalTokenId(
                    contractId: token.contractId.toBase58String(), position: position))
            else { continue }
            canonicalTokenIds[token.id] = canonicalId
            tokens[canonicalId] = token
        }
        return tokens
    }

    /// Canonical token id per `PersistentToken.id`. Only used on the queue.
    private var canonicalTokenIds: [Data: String] = [:]

    /// Owned snapshot of a `TokenBalanceUpsertFFI` row. Same
    /// rationale as `IdentityEntrySnapshot`: callbacks copy out the
    /// raw FFI struct fields before the trampoline returns, so the
    /// handler runs against pure-Swift values regardless of when the
    /// Rust-side allocation gets reclaimed.
    struct TokenBalanceUpsertSnapshot {
        let identityId: Data
        let tokenId: Data
        let balance: UInt64
    }

    /// Owned snapshot of a `TokenBalanceRemovalFFI` row.
    struct TokenBalanceRemovalSnapshot {
        let identityId: Data
        let tokenId: Data
    }

    // MARK: - DashPay contact-request persistence

    /// Apply a DashPay `ContactChangeSet` projection to SwiftData.
    ///
    /// Mapping:
    /// - Each `upsert.ContactRequestFFI` becomes one row keyed by
    ///   `(networkRaw, ownerIdentityId, contactIdentityId, isOutgoing)`
    ///   on `PersistentDashpayContactRequest`. The Rust side projects
    ///   `ContactChangeSet::sent_requests` / `incoming_requests` /
    ///   `established` into this flat array (with `is_outgoing`
    ///   stamped per row), so the upsert path is direction-agnostic.
    /// - Each `removedSent` row drops the matching outgoing row.
    /// - Each `removedIncoming` row drops the matching incoming row.
    /// - Each `ignored` entry (`isIgnored == true`) drops **every**
    ///   incoming row from that sender — ignore is per-sender, so a
    ///   rotated (bumped-`accountReference`) request is suppressed too
    ///   (unlike the old per-`accountReference` reject) — and upserts
    ///   the `PersistentDashpayIgnoredSender` row. An `unignored` entry
    ///   (`isIgnored == false`) deletes that ignored-sender row. The
    ///   Rust side owns ignore suppression across re-syncs (an ignored
    ///   sender never re-enters `upserts`); SwiftData only stops showing
    ///   them and persists the ignored set for the Ignored screen.
    ///
    /// The owner identity is required to exist in SwiftData before
    /// the row is inserted — the relationship is non-optional and
    /// `networkRaw` is read off it. Within a round identities apply
    /// before contacts (see the ordering in `FFIPersister::store`), and
    /// the wallet only stores contact requests of the identities it
    /// manages, so the owner is there. When it is not, or a fetch fails,
    /// this throws, and the callback fails the round: the store declares
    /// the private contact request scan state, so a round acknowledged
    /// without its contact requests would let the wallet store a read
    /// position past a request that was never saved, and no later scan
    /// would read it again. A failed round leaves the wallet's read
    /// position where it was, so the next scan stores the request.
    func persistContacts(
        walletId: Data,
        upserts: [ContactRequestSnapshot],
        removedSent: [ContactRequestRemovalSnapshot],
        removedIncoming: [ContactRequestRemovalSnapshot],
        ignored: [ContactIgnoredSenderSnapshot]
    ) throws {
        try onQueue {
            for entry in upserts {
                let ownerId = entry.ownerIdentityId
                let ownerDescriptor = FetchDescriptor<PersistentIdentity>(
                    predicate: #Predicate { $0.identityId == ownerId }
                )
                guard let owner = try backgroundContext.fetch(ownerDescriptor).first else {
                    SDKLogger.event(
                        "persistence_contact_refused",
                        category: .persistence,
                        severity: .error,
                        fields: [
                            "identity_reference": .reference(entry.ownerIdentityId),
                            "operation": .publicText("contact_upsert"),
                            "reason": .publicText("identity_missing"),
                        ]
                    )
                    throw PlatformWalletError.walletOperation(
                        "contact request owner identity is not persisted")
                }

                let networkRaw = owner.networkRaw
                let contactId = entry.contactIdentityId
                let isOutgoing = entry.isOutgoing
                let descriptor = FetchDescriptor<PersistentDashpayContactRequest>(
                    predicate: #Predicate {
                        $0.networkRaw == networkRaw
                            && $0.ownerIdentityId == ownerId
                            && $0.contactIdentityId == contactId
                            && $0.isOutgoing == isOutgoing
                    }
                )
                if let existing = try backgroundContext.fetch(descriptor).first {
                    // Refresh in place — every column is overwritten
                    // because the FFI snapshot is authoritative for
                    // the underlying `ContactRequest` document. This
                    // is also the path `established` rows take to
                    // promote a previously-pending row in place over
                    // its prior `sent_requests` / `incoming_requests`
                    // entry; the unique key is identical because the
                    // promotion doesn't change `(owner, contact,
                    // direction)`.
                    existing.senderKeyIndex = entry.senderKeyIndex
                    existing.recipientKeyIndex = entry.recipientKeyIndex
                    existing.accountReference = entry.accountReference
                    existing.encryptedPublicKey = entry.encryptedPublicKey
                    existing.encryptedAccountLabel = entry.encryptedAccountLabel
                    existing.autoAcceptProof = entry.autoAcceptProof
                    existing.coreHeightCreatedAt = entry.coreHeightCreatedAt
                    existing.createdAtMillis = entry.createdAtMillis
                    existing.paymentChannelBroken = entry.paymentChannelBroken
                    existing.contactAlias = entry.contactAlias
                    existing.contactNote = entry.contactNote
                    existing.contactHidden = entry.contactHidden
                    existing.contactAccountLabel = entry.contactAccountLabel
                    existing.contactAcceptedAccounts = entry.contactAcceptedAccounts
                    existing.encryptedShieldedAddress = entry.encryptedShieldedAddress
                    existing.contactShieldedAddress = entry.contactShieldedAddress
                    existing.externalAccountReference = entry.externalAccountReference
                    if existing.owner !== owner {
                        existing.owner = owner
                    }
                    existing.lastUpdated = Date()
                } else {
                    let row = PersistentDashpayContactRequest(
                        owner: owner,
                        contactIdentityId: entry.contactIdentityId,
                        isOutgoing: entry.isOutgoing,
                        senderKeyIndex: entry.senderKeyIndex,
                        recipientKeyIndex: entry.recipientKeyIndex,
                        accountReference: entry.accountReference,
                        encryptedPublicKey: entry.encryptedPublicKey,
                        encryptedAccountLabel: entry.encryptedAccountLabel,
                        autoAcceptProof: entry.autoAcceptProof,
                        coreHeightCreatedAt: entry.coreHeightCreatedAt,
                        createdAtMillis: entry.createdAtMillis,
                        paymentChannelBroken: entry.paymentChannelBroken
                    )
                    row.contactAlias = entry.contactAlias
                    row.contactNote = entry.contactNote
                    row.contactHidden = entry.contactHidden
                    row.contactAccountLabel = entry.contactAccountLabel
                    row.contactAcceptedAccounts = entry.contactAcceptedAccounts
                    row.encryptedShieldedAddress = entry.encryptedShieldedAddress
                    row.contactShieldedAddress = entry.contactShieldedAddress
                    row.externalAccountReference = entry.externalAccountReference
                    backgroundContext.insert(row)
                }
            }

            for tomb in removedSent {
                try deleteContactRow(
                    ownerId: tomb.ownerIdentityId,
                    contactId: tomb.contactIdentityId,
                    isOutgoing: true
                )
            }
            for tomb in removedIncoming {
                try deleteContactRow(
                    ownerId: tomb.ownerIdentityId,
                    contactId: tomb.contactIdentityId,
                    isOutgoing: false
                )
            }
            for row in ignored {
                if row.isIgnored {
                    // Ignore: (1) drop the sender's incoming row so the
                    // request stops showing in the pending UI, and (2)
                    // persist a durable ignored-sender row so the Rust
                    // `ignored_senders` set can be restored at load —
                    // without (2) the ignored sender resurfaces on the
                    // next post-relaunch sweep. Per-sender (no
                    // accountReference): ALL the sender's incoming rows go.
                    try deleteIgnoredSenderIncomingRows(
                        ownerId: row.ownerIdentityId,
                        senderId: row.senderIdentityId
                    )
                    try upsertIgnoredSender(row)
                } else {
                    // Un-ignore: delete the ignored-sender row so the
                    // sender's requests resurface on the next sweep (the
                    // Rust side rewinds the cursor to re-fetch them).
                    try deleteIgnoredSender(
                        ownerId: row.ownerIdentityId,
                        senderId: row.senderIdentityId
                    )
                }
            }
            // No save() — bracketed by changesetBegin/End from the
            // Rust store() round.
            _ = walletId  // reserved for future wallet-scope batching
        }
    }

    /// Delete the single `PersistentDashpayContactRequest` row matching
    /// `(ownerIdentityId, contactIdentityId, isOutgoing)`. The fourth
    /// uniqueness column (`networkRaw`) is implied by the owner — an
    /// identity belongs to exactly one network — so we don't have to
    /// fan out the predicate across networks. Silent on miss (no
    /// existing row): the FFI changeset replays tombstones, and an
    /// already-removed row is the success state. A failed fetch throws,
    /// failing the round.
    ///
    /// Assumes it's already running on `serialQueue`.
    private func deleteContactRow(ownerId: Data, contactId: Data, isOutgoing: Bool) throws {
        let direction = isOutgoing
        let descriptor = FetchDescriptor<PersistentDashpayContactRequest>(
            predicate: #Predicate {
                $0.ownerIdentityId == ownerId
                    && $0.contactIdentityId == contactId
                    && $0.isOutgoing == direction
            }
        )
        if let existing = try backgroundContext.fetch(descriptor).first {
            backgroundContext.delete(existing)
        }
    }

    /// Drop every incoming-request row from an ignored sender so their
    /// requests stop lingering in the UI store. Per-sender (no
    /// `accountReference` gate): unlike the old reject, ignore suppresses
    /// ALL of the sender's requests, including rotated ones. Silent on
    /// miss: an already-removed row is the success state.
    ///
    /// Assumes it's already running on `serialQueue`.
    private func deleteIgnoredSenderIncomingRows(ownerId: Data, senderId: Data) throws {
        let descriptor = FetchDescriptor<PersistentDashpayContactRequest>(
            predicate: #Predicate {
                $0.ownerIdentityId == ownerId
                    && $0.contactIdentityId == senderId
                    && $0.isOutgoing == false
            }
        )
        for row in try backgroundContext.fetch(descriptor) {
            backgroundContext.delete(row)
        }
    }

    /// Persist one ignored sender as a durable
    /// `PersistentDashpayIgnoredSender` row so the Rust `ignored_senders`
    /// set can be rebuilt at load. Without this the in-memory set starts
    /// empty after relaunch and the still-on-platform immutable
    /// `contactRequest`s re-ingest on the next sweep, resurfacing the
    /// ignored sender.
    ///
    /// Upsert keyed `(networkRaw, ownerIdentityId, ignoredSenderId)` — the
    /// Rust per-sender suppression key. Idempotent: a replay of the same
    /// ignore is a no-op. Requires the owner `PersistentIdentity` to exist
    /// (the row hangs off it); throws, failing the round, when it does not
    /// or a fetch fails, as `persistContacts` does for a contact row.
    ///
    /// Assumes it's already running on `serialQueue`.
    private func upsertIgnoredSender(_ row: ContactIgnoredSenderSnapshot) throws {
        let ownerId = row.ownerIdentityId
        let ownerDescriptor = FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == ownerId }
        )
        guard let owner = try backgroundContext.fetch(ownerDescriptor).first else {
            SDKLogger.event(
                "persistence_contact_refused",
                category: .persistence,
                severity: .error,
                fields: [
                    "identity_reference": .reference(row.ownerIdentityId),
                    "operation": .publicText("ignored_sender"),
                    "reason": .publicText("identity_missing"),
                ]
            )
            throw PlatformWalletError.walletOperation(
                "ignored sender owner identity is not persisted")
        }

        let networkRaw = owner.networkRaw
        let senderId = row.senderIdentityId
        let descriptor = FetchDescriptor<PersistentDashpayIgnoredSender>(
            predicate: #Predicate {
                $0.networkRaw == networkRaw
                    && $0.ownerIdentityId == ownerId
                    && $0.ignoredSenderId == senderId
            }
        )
        if try backgroundContext.fetch(descriptor).first == nil {
            backgroundContext.insert(
                PersistentDashpayIgnoredSender(
                    owner: owner,
                    ignoredSenderId: row.senderIdentityId
                )
            )
        }
    }

    /// Delete the ignored-sender row matching `(ownerId, senderId)` — the
    /// un-ignore path. Silent on miss: an already-removed row is the
    /// success state.
    ///
    /// Assumes it's already running on `serialQueue`.
    private func deleteIgnoredSender(ownerId: Data, senderId: Data) throws {
        let descriptor = FetchDescriptor<PersistentDashpayIgnoredSender>(
            predicate: #Predicate {
                $0.ownerIdentityId == ownerId
                    && $0.ignoredSenderId == senderId
            }
        )
        if let existing = try backgroundContext.fetch(descriptor).first {
            backgroundContext.delete(existing)
        }
    }

    /// Owned snapshot of a `ContactRequestFFI` row. Decouples the
    /// lifetime of the encrypted-key buffers from the Rust-side
    /// allocation: the callback copies them into Swift `Data` before
    /// returning, so `free_contact_requests_ffi` runs cleanly.
    struct ContactRequestSnapshot {
        let ownerIdentityId: Data
        let contactIdentityId: Data
        let isOutgoing: Bool
        let senderKeyIndex: UInt32
        let recipientKeyIndex: UInt32
        let accountReference: UInt32
        let encryptedPublicKey: Data
        let encryptedAccountLabel: Data?
        let autoAcceptProof: Data?
        let coreHeightCreatedAt: UInt32
        let createdAtMillis: UInt64
        let paymentChannelBroken: Bool
        /// Owner-private alias (contactInfo-backed, M3). Established
        /// rows only — nil for pending rows.
        let contactAlias: String?
        /// Owner-private note — same conventions as `contactAlias`.
        let contactNote: String?
        /// `contactInfo.displayHidden`.
        let contactHidden: Bool
        /// The contact's decrypted account label — system-derived,
        /// incoming-row only (nil on outgoing / pending rows).
        let contactAccountLabel: String?
        /// `EstablishedContact::accepted_accounts` — DIP-15 rotated-account
        /// acceptances. Established rows only (replicated onto both
        /// directions); empty for pending rows.
        let contactAcceptedAccounts: [UInt32]
        /// The request's `encryptedShieldedAddress` bytes, when it carries
        /// one. Stored as handed over; never opened here.
        var encryptedShieldedAddress: Data? = nil
        /// The raw 43-byte shielded address the wallet read from the
        /// contact's request — incoming row of an established contact only.
        var contactShieldedAddress: Data? = nil
        /// `EstablishedContact::external_account_reference` — the request
        /// reference the contact's outbound account was built from.
        /// Established rows only (replicated onto both directions); nil
        /// for pending rows.
        var externalAccountReference: UInt32? = nil
    }

    /// Owned snapshot of a `ContactRequestRemovalFFI` row. Carries
    /// just the `(owner, contact)` pair — the direction is implied
    /// by which array (`removed_sent` vs `removed_incoming`) the
    /// removal came from on the FFI side.
    struct ContactRequestRemovalSnapshot {
        let ownerIdentityId: Data
        let contactIdentityId: Data
    }

    /// Owned snapshot of a `ContactIgnoredSenderFFI` row. The per-sender
    /// suppression key is `(owner, sender)` — no `accountReference`, so an
    /// ignored sender's requests are ALL suppressed (rotations included).
    /// `isIgnored` is the insert/remove bit: `true` ⇒ persist the
    /// ignored-sender row (an ignore); `false` ⇒ delete it (an un-ignore).
    struct ContactIgnoredSenderSnapshot {
        let ownerIdentityId: Data
        let senderIdentityId: Data
        let isIgnored: Bool
    }

    // MARK: - DashPay payment-history persistence

    /// Apply one `on_persist_dashpay_payments_fn` persister-callback
    /// batch — payment rows flattened out of a Rust `store()` round,
    /// grouped by owner identity. This is the event-driven write half
    /// of the payment durability loop: it fires on every round whose
    /// changeset carries payment rows (a live `send_payment`, a
    /// pending→confirmed sweep flip, a reconstruction upsert, a refresh), so
    /// Sent entries + memos are durable without any UI surface ever
    /// appearing.
    ///
    /// Runs mid-round: rows are staged on `backgroundContext` and ride
    /// the round's `endChangeset` commit/rollback. A group whose owner
    /// `PersistentIdentity` row isn't resolvable — not even as a
    /// pending insert staged by this round's identities callback,
    /// which fires first — is parked on `deferredPaymentUpserts`;
    /// `endChangeset` stages parked groups before the round's single
    /// save and fails the round if an owner is still unresolvable (see
    /// that field's doc).
    func persistDashpayPayments(
        walletId: Data,
        entriesByOwner: [Data: [DashPayPayment]]
    ) {
        onQueue {
            _ = walletId
            for (ownerId, payments) in entriesByOwner {
                if !stageDashpayPaymentUpserts(ownerIdentityId: ownerId, payments: payments) {
                    deferredPaymentUpserts.append((ownerId, payments))
                }
            }
            // No save here even outside a round: the Rust store() round
            // that invoked this callback brackets it with begin/end, so
            // `inChangeset` is set in practice; if a host ever fires it
            // without a bracket, the next round's own save flushes the
            // stage (autosave is disabled on this context — see init).
        }
    }

    /// Stage upserts for one owner's payment rows on
    /// `backgroundContext`: shared core of the persister callback
    /// and the replay of parked rows. No `save()`; the round commits.
    /// Returns `false` when the owner
    /// `PersistentIdentity` row doesn't exist, not even as a pending
    /// insert in the open round, or when a row cannot be read. The caller
    /// parks the group and stages all of it again before the round's save.
    /// Must run on `serialQueue`.
    ///
    /// Upsert-only: the Rust `dashpay_payments` map is append-only
    /// history (keyed by txid), so this never has to delete rows;
    /// cascade from the owner identity handles wallet wipes. Rows are
    /// keyed `(networkRaw, ownerIdentityId, txid)`.
    private func stageDashpayPaymentUpserts(
        ownerIdentityId: Data,
        payments: [DashPayPayment]
    ) -> Bool {
        let ownerId = ownerIdentityId
        let ownerDescriptor = FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == ownerId }
        )
        guard let owner = try? modelFetcher.fetch(ownerDescriptor, in: backgroundContext).first else {
            return false
        }
        let networkRaw = owner.networkRaw

        for payment in payments {
            guard !payment.txid.isEmpty else { continue }
            let txid = payment.txid
            let descriptor = FetchDescriptor<PersistentDashpayPayment>(
                predicate: #Predicate {
                    $0.networkRaw == networkRaw
                        && $0.ownerIdentityId == ownerId
                        && $0.txid == txid
                }
            )
            guard let stored = try? modelFetcher.fetch(descriptor, in: backgroundContext) else {
                return false
            }
            if let existing = stored.first {
                // Refresh in place only when a field actually changed.
                // `status` is the field that moves. A refresh hands over the
                // whole history, and a no-op rewrite would re-fire every
                // `@Query` observer of an open payment list.
                let changed = existing.counterpartyIdentityId != payment.counterpartyId
                    || existing.amountDuffs != payment.amountDuffs
                    || existing.directionRaw != payment.direction.rawValue
                    || existing.statusRaw != payment.status.rawValue
                    || existing.memo != payment.memo
                    || existing.owner !== owner
                if changed {
                    existing.counterpartyIdentityId = payment.counterpartyId
                    existing.amountDuffs = payment.amountDuffs
                    existing.directionRaw = payment.direction.rawValue
                    existing.statusRaw = payment.status.rawValue
                    existing.memo = payment.memo
                    if existing.owner !== owner {
                        existing.owner = owner
                    }
                    existing.lastUpdated = Date()
                }
            } else {
                let row = PersistentDashpayPayment(
                    owner: owner,
                    counterpartyIdentityId: payment.counterpartyId,
                    amountDuffs: payment.amountDuffs,
                    direction: payment.direction,
                    status: payment.status,
                    txid: payment.txid,
                    memo: payment.memo
                )
                backgroundContext.insert(row)
            }
        }
        return true
    }

    // MARK: - Identity key derivation-path helpers

    /// Resolve the wallet's network and format the derivation path of the
    /// identity key of `keyType` at `(identityIndex, keyIndex)`, as Rust gives
    /// it for that key type (`KeyDerivation.identityKeyDerivationPath`). Pure
    /// string formatting (the FFI formatter takes only network, key type and
    /// indices, no mnemonic — not key derivation). `nil` if the wallet row is
    /// missing or Rust refuses the key type or slot; throws when the row
    /// cannot be read. Scoped to THIS handler's
    /// network via `walletRecordPredicate`, since the same `walletId` can have
    /// a row per network.
    private func identityKeyDerivationPath(
        walletId: Data,
        keyType: UInt8,
        indices: (identityIndex: UInt32, keyIndex: UInt32)
    ) throws -> String? {
        let walletDescriptor = FetchDescriptor<PersistentWallet>(
            predicate: walletRecordPredicate(walletId: walletId)
        )
        guard let persistentWallet = try modelFetcher.fetch(walletDescriptor, in: backgroundContext).first else {
            return nil
        }
        let network: Network = persistentWallet.network ?? .testnet
        return try? KeyDerivation.identityKeyDerivationPath(
            network: network,
            keyType: keyType,
            identityIndex: indices.identityIndex,
            keyIndex: indices.keyIndex
        )
    }

    /// One-time, Keychain-driven, self-verifying backfill of the derivation
    /// breadcrumb columns for `walletId`'s identity keys that were materialized
    /// before those columns existed. For each `identity_privkey.*` item owned
    /// by the wallet it matches the `PersistentPublicKey` row by public key and
    /// — when the stored path is the path Rust gives for the row's key type at
    /// its indices (a seedless self-check) — writes
    /// `(walletId, identityDerivationPath)` so the key signs via the resolver
    /// instead of the stored scalar.
    ///
    /// Idempotent: rows that already carry a path are skipped. Keychain-sourced,
    /// so it heals even after a SwiftData store rebuild. The sign-time pubkey
    /// binding is the ultimate guard; this only rejects an obviously-corrupt
    /// path up front. A non-zero `failed` count means some materialized key
    /// could not be migrated — a signal the scalar-deletion gate must not be
    /// crossed yet.
    /// Fire-and-forget production entry: scans the Keychain and runs the
    /// backfill on the serial queue, OFF the calling (main) thread — the
    /// `@MainActor` unlock path must not block on the Keychain scan + the
    /// serial-queue SwiftData work. Safe to run lazily: an un-migrated key
    /// still signs via the stored-scalar fallback until this heals it.
    func scheduleBackfillIdentityKeyBreadcrumbs(walletId: Data) {
        let walletIdHex = walletId.toHexString()
        serialQueue.async { [weak self] in
            guard let self else { return }
            let items = KeychainManager.shared.allIdentityPrivateKeyMetadata()
                .filter { $0.walletId.caseInsensitiveCompare(walletIdHex) == .orderedSame }
            _ = self.backfillCore(walletId: walletId, items: items)
        }
    }

    /// Testable entry point: the caller supplies the metadata items (so a unit
    /// test can inject them without the real Keychain). Runs the SwiftData work
    /// synchronously on the serial queue.
    @discardableResult
    func backfillIdentityKeyBreadcrumbs(
        walletId: Data,
        items: [KeychainManager.IdentityPrivateKeyMetadata]
    ) -> (written: Int, skipped: Int, failed: Int) {
        onQueue { backfillCore(walletId: walletId, items: items) }
    }

    /// The row a Keychain metadata item describes, among `rows`, the rows
    /// holding its public key bytes: the one whose key id is the item's and
    /// whose identity the item names (by Base58 id, or by hex id as Add Key
    /// tags it). Two identities can hold the same non-unique key data (an
    /// `ML_DSA_65_HASH256` key, for example), so the bytes alone do not pick
    /// the row, and the first row holding them may be another identity's. An
    /// item that names no identity (registration's `pending`, or empty) is
    /// matched by its key id only when exactly one row holding the bytes has
    /// it; otherwise no row is picked and nothing is written.
    static func backfillRow(
        for meta: KeychainManager.IdentityPrivateKeyMetadata,
        among rows: [PersistentPublicKey]
    ) -> PersistentPublicKey? {
        let candidates = rows.filter { UInt32(bitPattern: $0.keyId) == meta.keyId }
        if meta.identityId.isEmpty || meta.identityId == "pending" {
            return candidates.count == 1 ? candidates[0] : nil
        }
        let hexNamedIdentity = Data(hexString: meta.identityId)
            .flatMap { $0.count == 32 ? $0.toBase58String() : nil }
        return candidates.first { row in
            row.identityId == meta.identityId || row.identityId == hexNamedIdentity
        }
    }

    /// Backfill body. **Assumes it is already running on `serialQueue`** (it
    /// touches `backgroundContext` directly — do not wrap in `onQueue`).
    private func backfillCore(
        walletId: Data,
        items: [KeychainManager.IdentityPrivateKeyMetadata]
    ) -> (written: Int, skipped: Int, failed: Int) {
        guard !items.isEmpty else { return (0, 0, 0) }

        // A backfill that lands mid-round must NOT touch `backgroundContext`:
        // its save() would flush the round's staged writes early, and even a
        // save-less mutation would ride the round's own `save()`/`rollback()`.
        // Park the request and let `endChangeset` replay it once the round has
        // settled. Nothing is written on this call — the caller (unlock path)
        // is fire-and-forget, and the deletion-gate `failed` count is only read
        // from the synchronous, out-of-round entry point.
        if inChangeset {
            deferredBackfills.append((walletId: walletId, items: items))
            SDKLogger.event(
                "persistence_backfill_deferred",
                category: .persistence,
                severity: .debug,
                fields: [
                    "item_count": .integer(Int64(items.count)),
                    "wallet_reference": .reference(walletId),
                ]
            )
            return (0, 0, 0)
        }

        var written = 0
        var skipped = 0
        var failed = 0

        let walletDescriptor = FetchDescriptor<PersistentWallet>(
            predicate: walletRecordPredicate(walletId: walletId)
        )
        let network: Network =
            (try? backgroundContext.fetch(walletDescriptor).first)?.network ?? .testnet

        for meta in items {
            guard let pubKeyData = Data(hexString: meta.publicKey) else {
                failed += 1
                continue
            }
            let descriptor = FetchDescriptor<PersistentPublicKey>(
                predicate: #Predicate<PersistentPublicKey> { $0.publicKeyData == pubKeyData }
            )
            let rows = (try? backgroundContext.fetch(descriptor)) ?? []
            guard let row = Self.backfillRow(for: meta, among: rows) else {
                // No row yet (e.g. store rebuilt before discovery re-ran), or
                // none this item identifies. Discovery re-materializes and
                // writes the column itself; nothing for the backfill to heal
                // here.
                continue
            }
            if row.identityDerivationPath != nil {
                skipped += 1
                continue
            }
            // The row's own key type picks the path, through the same Rust
            // formatter the persister uses: a row whose type Rust does not
            // derive (or whose stored type does not read) has no path and
            // fails the check, and a row of the hardened tree or the P-384
            // tree passes only with its own tree's path.
            guard
                let rowKeyType = UInt8(row.keyType),
                let expectedPath = try? KeyDerivation.identityKeyDerivationPath(
                    network: network,
                    keyType: rowKeyType,
                    identityIndex: meta.identityIndex,
                    keyIndex: meta.keyIndex
                ),
                expectedPath == meta.derivationPath
            else {
                SDKLogger.event(
                    "persistence_backfill_item_failed",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "public_key_reference": .referenceString(meta.publicKey),
                        "reason": .publicText("derivation_path_mismatch"),
                        "wallet_reference": .reference(walletId),
                    ]
                )
                failed += 1
                continue
            }
            row.walletId = walletId
            row.identityDerivationPath = meta.derivationPath
            written += 1
        }

        // Save only when a row actually changed; `failed`/`skipped` paths never
        // mutate the context.
        if written > 0 {
            do {
                try backgroundContext.save()
            } catch {
                SDKLogger.event(
                    "persistence_backfill_save_failed",
                    category: .persistence,
                    severity: .error,
                    fields: [
                        "attempted_count": .integer(Int64(written)),
                        "wallet_reference": .reference(walletId),
                    ],
                    error: error
                )
                backgroundContext.rollback()
                failed += written
                written = 0
            }
        }
        if written > 0 || failed > 0 {
            SDKLogger.event(
                "persistence_backfill_completed",
                category: .persistence,
                fields: [
                    "failed_count": .integer(Int64(failed)),
                    "skipped_count": .integer(Int64(skipped)),
                    "wallet_reference": .reference(walletId),
                    "written_count": .integer(Int64(written)),
                ]
            )
        }
        return (written, skipped, failed)
    }

    // MARK: - Identity balance freshness (additive persistence extension)

    /// Matches legacy identity persistence when the wallet's network is
    /// unresolved. Throws when the wallet row cannot be read: filed under a
    /// guessed network, the freshness would not be found again.
    private func balanceMetadataNetworkRaw(walletId: Data) throws -> UInt32 {
        (try self.network ?? walletNetworkChecked(walletId: walletId) ?? .testnet).rawValue
    }

    private func balanceMetadataDescriptor(networkRaw: UInt32, walletId: Data, identityId: Data)
        -> FetchDescriptor<PersistentIdentityBalanceMetadata> {
        return FetchDescriptor(predicate: #Predicate {
            $0.networkRaw == networkRaw && $0.walletId == walletId && $0.identityId == identityId
        })
    }

    func persistIdentityBalanceBlockTime(walletId: Data, identityId: Data, blockTime: BlockTime?) throws {
        try onQueue {
            guard inChangeset else {
                throw PlatformWalletError.walletOperation("Balance metadata requires an identity changeset")
            }
            let networkRaw = try balanceMetadataNetworkRaw(walletId: walletId)
            let descriptor = balanceMetadataDescriptor(
                networkRaw: networkRaw, walletId: walletId, identityId: identityId)
            let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first
            guard let blockTime else {
                if let existing { backgroundContext.delete(existing) }
                return
            }
            if let existing {
                existing.platformHeight = Int64(bitPattern: blockTime.height)
                existing.coreHeight = blockTime.core_height
                existing.timestampMillis = Int64(bitPattern: blockTime.timestamp)
            } else {
                // An unresolved legacy network can mislabel this sidecar as testnet;
                // scoped deletion may retain it until an unscoped orphan purge.
                backgroundContext.insert(PersistentIdentityBalanceMetadata(
                    networkRaw: networkRaw, walletId: walletId, identityId: identityId,
                    platformHeight: blockTime.height, coreHeight: blockTime.core_height,
                    timestampMillis: blockTime.timestamp))
            }
            // endChangeset performs the atomic save with the balance itself.
        }
    }

    func loadIdentityBalanceBlockTime(walletId: Data, identityId: Data) throws -> BlockTime? {
        try onQueue {
            let descriptor = balanceMetadataDescriptor(
                networkRaw: try balanceMetadataNetworkRaw(walletId: walletId),
                walletId: walletId, identityId: identityId)
            guard let row = try modelFetcher.fetch(descriptor, in: backgroundContext).first else { return nil }
            return BlockTime(height: UInt64(bitPattern: row.platformHeight), core_height: row.coreHeight,
                             timestamp: UInt64(bitPattern: row.timestampMillis))
        }
    }

    // MARK: - Private contact request scan state (additive persistence extension)

    /// One identity's read position in DashPay's private contact request store.
    struct PrivateContactRequestsPositionRow: Equatable {
        let identityId: Data
        let position: UInt64
        /// Opaque to this side: stored and handed back as it came.
        let keyFingerprint: Data
        /// Stored and handed back as it came.
        var privatePaymentsUnresolved: Bool = false
    }

    /// The shielded address `contactId`'s private request to `ownerId` carries.
    struct PrivateShieldedAddressRow: Equatable {
        let ownerId: Data
        let contactId: Data
        let address: Data
    }

    /// The `(owner, contact)` pair of a shielded address the round removed.
    struct PrivateShieldedAddressKey: Equatable {
        let ownerId: Data
        let contactId: Data
    }

    /// The network the scan state of `walletId` is stored under, as for the
    /// identity rows it belongs with: this handler's, else the wallet row's.
    /// Nil when neither is known (a handler configured with no network, and
    /// the wallet's row already gone). A write then refuses rather than file
    /// the state under a guessed network, and a read takes the wallet's rows
    /// under every stored network: a position record kept marked for a
    /// removed wallet carries the network it was stored under, and guessing
    /// one would read a kept record as absent.
    private func scanStateNetworkRaw(walletId: Data) -> UInt32? {
        (self.network ?? walletNetwork(walletId: walletId))?.rawValue
    }

    /// Apply a round's scan state. Identities the round removed lose theirs
    /// first, so a new position or address in the same round stands.
    func persistPrivateContactScanState(
        walletId: Data,
        positions: [PrivateContactRequestsPositionRow],
        addresses: [PrivateShieldedAddressRow],
        removedAddresses: [PrivateShieldedAddressKey],
        clearedIdentities: [Data]
    ) throws {
        try onQueue {
            guard inChangeset else {
                throw PlatformWalletError.walletOperation(
                    "Private contact request scan state requires a changeset")
            }
            guard let networkRaw = scanStateNetworkRaw(walletId: walletId) else {
                throw PlatformWalletError.walletOperation(
                    "No network to store the private contact request scan state under")
            }
            for identityId in clearedIdentities {
                for row in try backgroundContext.fetch(FetchDescriptor<PersistentPrivateContactRequestsPosition>(
                    predicate: #Predicate {
                        $0.networkRaw == networkRaw && $0.walletId == walletId && $0.identityId == identityId
                    })) {
                    backgroundContext.delete(row)
                }
                for row in try backgroundContext.fetch(FetchDescriptor<PersistentPrivateShieldedAddress>(
                    predicate: #Predicate {
                        $0.networkRaw == networkRaw && $0.walletId == walletId && $0.ownerId == identityId
                    })) {
                    backgroundContext.delete(row)
                }
            }
            for row in positions {
                let identityId = row.identityId
                let existing = try backgroundContext.fetch(FetchDescriptor<PersistentPrivateContactRequestsPosition>(
                    predicate: #Predicate {
                        $0.networkRaw == networkRaw && $0.walletId == walletId && $0.identityId == identityId
                    })).first
                if let existing {
                    existing.position = Int64(bitPattern: row.position)
                    existing.keyFingerprint = row.keyFingerprint
                    existing.privatePaymentsUnresolved = row.privatePaymentsUnresolved
                } else {
                    backgroundContext.insert(PersistentPrivateContactRequestsPosition(
                        networkRaw: networkRaw, walletId: walletId, identityId: identityId,
                        position: row.position, keyFingerprint: row.keyFingerprint,
                        privatePaymentsUnresolved: row.privatePaymentsUnresolved))
                }
            }
            for row in addresses {
                let ownerId = row.ownerId
                let contactId = row.contactId
                let existing = try backgroundContext.fetch(FetchDescriptor<PersistentPrivateShieldedAddress>(
                    predicate: #Predicate {
                        $0.networkRaw == networkRaw && $0.walletId == walletId
                            && $0.ownerId == ownerId && $0.contactId == contactId
                    })).first
                if let existing {
                    existing.address = row.address
                } else {
                    backgroundContext.insert(PersistentPrivateShieldedAddress(
                        networkRaw: networkRaw, walletId: walletId, ownerId: ownerId,
                        contactId: contactId, address: row.address))
                }
            }
            for key in removedAddresses {
                let ownerId = key.ownerId
                let contactId = key.contactId
                for row in try backgroundContext.fetch(FetchDescriptor<PersistentPrivateShieldedAddress>(
                    predicate: #Predicate {
                        $0.networkRaw == networkRaw && $0.walletId == walletId
                            && $0.ownerId == ownerId && $0.contactId == contactId
                    })) {
                    backgroundContext.delete(row)
                }
            }
            // endChangeset performs the atomic save with the round's contacts.
        }
    }

    /// The ids of every wallet this handler's network keeps private contact
    /// request scan state for, a removed wallet whose marked position
    /// records outlived it included. Rust reads each one its wallet-list
    /// load does not return and hands its marked records to the wallet as
    /// retained. A handler configured with no network lists the wallets of
    /// every stored network rather than guess one: a kept record carries the
    /// network it was stored under. Throws when the store cannot be read.
    func loadPrivateContactScanStateWalletIds() throws -> [Data] {
        try onQueue {
            let positions: [PersistentPrivateContactRequestsPosition]
            if let networkRaw = self.network?.rawValue {
                positions = try backgroundContext.fetch(FetchDescriptor<PersistentPrivateContactRequestsPosition>(
                    predicate: #Predicate { $0.networkRaw == networkRaw }))
            } else {
                positions = try backgroundContext.fetch(FetchDescriptor<PersistentPrivateContactRequestsPosition>())
            }
            var seen = Set<Data>()
            return positions.compactMap { seen.insert($0.walletId).inserted ? $0.walletId : nil }
        }
    }

    /// The stored scan state of `walletId`. Throws when the store cannot be
    /// read, so the load fails rather than reading the store from its start.
    func loadPrivateContactScanState(walletId: Data) throws
        -> (positions: [PrivateContactRequestsPositionRow], addresses: [PrivateShieldedAddressRow]) {
        try onQueue {
            let positions: [PersistentPrivateContactRequestsPosition]
            let addresses: [PersistentPrivateShieldedAddress]
            if let networkRaw = scanStateNetworkRaw(walletId: walletId) {
                positions = try backgroundContext.fetch(FetchDescriptor<PersistentPrivateContactRequestsPosition>(
                    predicate: #Predicate { $0.networkRaw == networkRaw && $0.walletId == walletId }))
                addresses = try backgroundContext.fetch(FetchDescriptor<PersistentPrivateShieldedAddress>(
                    predicate: #Predicate { $0.networkRaw == networkRaw && $0.walletId == walletId }))
            } else {
                // No network known: every stored scope, not a guessed one.
                positions = try backgroundContext.fetch(FetchDescriptor<PersistentPrivateContactRequestsPosition>(
                    predicate: #Predicate { $0.walletId == walletId }))
                addresses = try backgroundContext.fetch(FetchDescriptor<PersistentPrivateShieldedAddress>(
                    predicate: #Predicate { $0.walletId == walletId }))
            }
            return (
                positions.map {
                    PrivateContactRequestsPositionRow(
                        identityId: $0.identityId, position: UInt64(bitPattern: $0.position),
                        keyFingerprint: $0.keyFingerprint,
                        privatePaymentsUnresolved: $0.privatePaymentsUnresolved)
                },
                addresses.map {
                    PrivateShieldedAddressRow(ownerId: $0.ownerId, contactId: $0.contactId, address: $0.address)
                }
            )
        }
    }

    // MARK: - Locked outpoints (additive persistence extension)

    /// One entry of a round's outpoint lock changes.
    struct OutpointLockChange: Equatable {
        /// 36 bytes, as `PersistentTxo.outpoint`.
        let outpoint: Data
        /// `true`: store the lock. `false`: delete it.
        let locked: Bool
    }

    /// Apply a round's outpoint lock changes: a row for each lock, no row
    /// for each unlock. A lock needs no coin behind it, so it never touches
    /// `PersistentTxo`. Throws to fail the round: a lock dropped here would
    /// hand a masternode collateral back to coin selection after the next
    /// restart.
    ///
    /// Gated on the wallet's row like the round's other core callbacks (a
    /// stale callback after the wallet's deletion has nothing to write to,
    /// and that is not a failure), and stored under this handler's network,
    /// else the wallet row's. With neither known the write refuses, like the
    /// private contact request scan state, rather than file the lock under a
    /// guessed network or report a lock stored that is not: a lock made by
    /// hand cannot be made again from a registration on the next load.
    func persistWalletChangesetOutpointLocks(walletId: Data, locks: [OutpointLockChange]) throws {
        try onQueue {
            guard inChangeset else {
                throw PlatformWalletError.walletOperation("Outpoint locks require a changeset")
            }
            let wallet: PersistentWallet
            switch roundWalletLookup(walletId: walletId, callback: "wallet_changeset_outpoint_locks") {
            case .failed:
                throw PlatformWalletError.walletOperation("Could not read the wallet of the outpoint locks")
            case .absent: return
            case .found(let row): wallet = row
            }
            guard let networkRaw = (self.network ?? wallet.network)?.rawValue else {
                throw PlatformWalletError.walletOperation("No network to store the outpoint locks under")
            }
            var stored: [Data: PersistentLockedOutpoint] = [:]
            for row in try backgroundContext.fetch(FetchDescriptor<PersistentLockedOutpoint>(
                predicate: #Predicate { $0.networkRaw == networkRaw && $0.walletId == walletId })) {
                stored[row.outpoint] = row
            }
            for change in locks {
                if !change.locked {
                    if let row = stored.removeValue(forKey: change.outpoint) {
                        backgroundContext.delete(row)
                    }
                } else if stored[change.outpoint] == nil {
                    let row = PersistentLockedOutpoint(
                        networkRaw: networkRaw, walletId: walletId, outpoint: change.outpoint)
                    backgroundContext.insert(row)
                    stored[change.outpoint] = row
                }
            }
            // endChangeset performs the atomic save with the round's core rows.
        }
    }

    /// Every outpoint stored as locked for `walletId`, as 36-byte keys.
    /// Throws when the store cannot be read, so the load fails rather than
    /// restoring the wallet with its collateral spendable. With no network
    /// known the wallet's locks are read under every stored network rather
    /// than a guessed one.
    func loadWalletLockedOutpoints(walletId: Data) throws -> [Data] {
        try onQueue {
            let rows: [PersistentLockedOutpoint]
            if let networkRaw = (self.network ?? walletNetwork(walletId: walletId))?.rawValue {
                rows = try backgroundContext.fetch(FetchDescriptor<PersistentLockedOutpoint>(
                    predicate: #Predicate { $0.networkRaw == networkRaw && $0.walletId == walletId }))
            } else {
                rows = try backgroundContext.fetch(FetchDescriptor<PersistentLockedOutpoint>(
                    predicate: #Predicate { $0.walletId == walletId }))
            }
            return rows.map(\.outpoint)
        }
    }

    // MARK: - Pending broadcasts (additive persistence extension)

    /// A signed transaction Rust is about to send.
    struct PendingBroadcast: Equatable {
        /// 32 wire-order bytes.
        let txid: Data
        let transactionData: Data
        let storedAtMs: UInt64
    }

    /// One entry of a round's changes to the stored transactions.
    enum PendingBroadcastChange: Equatable {
        case store(PendingBroadcast)
        case delete(txid: Data)
    }

    /// Apply a round's changes to the transactions stored before they are
    /// sent. Throws to fail the round: Rust does not send a transaction whose
    /// row was refused.
    ///
    /// Gated on the wallet's row and filed under its network as the outpoint
    /// locks are. A wallet with no row has nothing to delete, but a
    /// transaction to store for it is refused, because it would be sent
    /// without being kept. A deletion is refused in a round that could not
    /// read a coin (`roundMissedACoin`): the whole round rolls back, and the
    /// row stays until Rust delivers the round again or the next load finds it.
    ///
    /// Throws `PendingBroadcastPersistenceError` only: its callback tells Rust
    /// by it that nothing was kept.
    func persistWalletChangesetPendingBroadcasts(
        walletId: Data, changes: [PendingBroadcastChange]
    ) throws {
        try onQueue {
            guard inChangeset else {
                throw PendingBroadcastPersistenceError.requiresChangeset
            }
            let wallet: PersistentWallet
            switch roundWalletLookup(walletId: walletId, callback: "wallet_changeset_pending_broadcasts") {
            case .failed:
                throw PendingBroadcastPersistenceError.unreadable
            case .absent:
                let stores = changes.contains { if case .store = $0 { true } else { false } }
                guard !stores else {
                    throw PendingBroadcastPersistenceError.walletMissing
                }
                return
            case .found(let row): wallet = row
            }
            guard let networkRaw = (self.network ?? wallet.network)?.rawValue else {
                throw PendingBroadcastPersistenceError.networkUnknown
            }
            var stored: [Data: PersistentPendingBroadcast] = [:]
            for row in try fetchPendingBroadcastRows(walletId: walletId, networkRaw: networkRaw) {
                stored[row.txid] = row
            }
            for change in changes {
                switch change {
                case .delete(let txid):
                    if let row = stored.removeValue(forKey: txid) {
                        guard !roundMissedACoin else {
                            throw PendingBroadcastPersistenceError.unreadable
                        }
                        backgroundContext.delete(row)
                    }
                case .store(let pending):
                    if let row = stored[pending.txid] {
                        row.transactionData = pending.transactionData
                        row.storedAtMs = pending.storedAtMs
                    } else {
                        let row = PersistentPendingBroadcast(
                            networkRaw: networkRaw, walletId: walletId, txid: pending.txid,
                            transactionData: pending.transactionData, storedAtMs: pending.storedAtMs)
                        backgroundContext.insert(row)
                        stored[pending.txid] = row
                    }
                }
            }
            // endChangeset performs the atomic save with the round's core rows.
        }
    }

    private func fetchPendingBroadcastRows(
        walletId: Data, networkRaw: UInt32
    ) throws -> [PersistentPendingBroadcast] {
        do {
            return try modelFetcher.fetch(FetchDescriptor<PersistentPendingBroadcast>(
                predicate: #Predicate { $0.networkRaw == networkRaw && $0.walletId == walletId }),
                in: backgroundContext)
        } catch {
            throw PendingBroadcastPersistenceError.unreadable
        }
    }

    /// Every transaction stored for `walletId` and not deleted since. Throws
    /// when the store cannot be read, the wallet's network included, so the
    /// load fails rather than forgetting a payment. So it does for a txid that
    /// is not 32 bytes: it names no row Rust could delete. With no network
    /// known there is none: none can be stored then.
    func loadWalletPendingBroadcasts(walletId: Data) throws -> [PendingBroadcast] {
        try onQueue {
            let known: Network?
            do {
                known = try self.network ?? walletNetworkChecked(walletId: walletId)
            } catch {
                throw PendingBroadcastPersistenceError.unreadable
            }
            guard let networkRaw = known?.rawValue else { return [] }
            return try fetchPendingBroadcastRows(walletId: walletId, networkRaw: networkRaw).map {
                guard $0.txid.count == 32 else { throw PendingBroadcastPersistenceError.malformedTxid }
                return PendingBroadcast(
                    txid: $0.txid, transactionData: $0.transactionData, storedAtMs: $0.storedAtMs)
            }
        }
    }

    // MARK: - Account balances (additive persistence extension)

    /// One account's Core balance as Rust sent it, named by the account
    /// tuple the changeset callback upserts on. The immature and locked
    /// parts of the row have no column and are not carried.
    struct AccountBalanceChange: Equatable {
        let account: AccountLookupKey
        let confirmed: UInt64
        let unconfirmed: UInt64
    }

    /// Store each account's balance as Rust sent it on that account's rows.
    /// When either value differs from what a row holds, `balanceConfirmed`
    /// and `balanceUnconfirmed` take the values given and `lastUpdated`
    /// moves; otherwise the row is left as it is. Rust sends every account
    /// that holds the wallet's own coins with its whole balance, right after
    /// the round's changeset callback, so a row that callback created is
    /// already staged. An account this store holds no row for is skipped:
    /// account rows come from registration and the changeset callback, never
    /// from here.
    ///
    /// A row is matched as `findAccountRow` matches one: a row that predates
    /// the identity columns stores `Data()` where Rust sends 32 zero bytes,
    /// and both mean "no identity". Every matching row is written. A read
    /// that fails throws, and the shim fails the round with it, as every
    /// other callback of the round does.
    func persistWalletChangesetAccountBalances(walletId: Data, balances: [AccountBalanceChange]) throws {
        try onQueue {
            for change in balances {
                for account in try accountRows(walletId: walletId, key: change.account)
                where account.balanceConfirmed != change.confirmed
                    || account.balanceUnconfirmed != change.unconfirmed {
                    account.balanceConfirmed = change.confirmed
                    account.balanceUnconfirmed = change.unconfirmed
                    account.lastUpdated = Date()
                }
            }
            saveBackgroundContextIfNeeded(operation: "account_balances", walletId: walletId)
        }
    }

    /// Every row of the account `key` names, with an empty identity column
    /// read as 32 zero bytes on both sides (see
    /// `persistWalletChangesetAccountBalances`). A read that fails throws.
    private func accountRows(walletId: Data, key: AccountLookupKey) throws -> [PersistentAccount] {
        let typeTag = key.typeTag
        let index = key.index
        let descriptor = FetchDescriptor<PersistentAccount>(
            predicate: #Predicate {
                $0.wallet.walletId == walletId
                    && $0.accountType == typeTag
                    && $0.accountIndex == index
            }
        )
        func identity(_ data: Data) -> Data {
            data.isEmpty ? Data(count: 32) : data
        }
        return try modelFetcher.fetch(descriptor, in: backgroundContext).filter { row in
            row.standardTag == key.standardTag
                && row.registrationIndex == key.registrationIndex
                && row.keyClass == key.keyClass
                && identity(row.userIdentityId) == identity(key.userIdentityId)
                && identity(row.friendIdentityId) == identity(key.friendIdentityId)
        }
    }

    // MARK: - Post-quantum Platform addresses (additive persistence extension)

    /// Where the key of a post-quantum Platform address is derived.
    struct P2pqkhAddressSlot: Hashable {
        let accountIndex: UInt32
        let keyClass: UInt32
        let keyType: UInt8
        let addressIndex: UInt32
    }

    /// One post-quantum Platform address as it crosses the persistence
    /// boundary.
    struct P2pqkhAddressEntry: Equatable {
        struct Funds: Equatable {
            let balance: UInt64
            let nonce: UInt32
            let asOfHeight: UInt64
        }

        let slot: P2pqkhAddressSlot
        /// 32 bytes.
        let hash: Data
        /// The proven state; `nil` when the entry says nothing of it.
        let funds: Funds?
        let used: Bool
    }

    /// Apply a round's post-quantum Platform addresses, one row per slot: the
    /// proven state is replaced only by an entry that carries one, and the
    /// used marker is only ever set. Throws to fail the round when an entry
    /// names another address for a stored slot, or a stored address at
    /// another slot: SwiftData would otherwise overwrite the row of the
    /// `#Unique` clash, and the wallet would stop watching an address that
    /// may hold credits.
    ///
    /// Gated on the wallet's row and filed under a known network, as the
    /// outpoint locks are.
    func persistP2pqkhAddresses(walletId: Data, entries: [P2pqkhAddressEntry]) throws {
        try onQueue {
            guard inChangeset else {
                throw PlatformWalletError.walletOperation("P2PQKH addresses require a changeset")
            }
            let wallet: PersistentWallet
            switch roundWalletLookup(walletId: walletId, callback: "p2pqkh_addresses") {
            case .failed:
                throw PlatformWalletError.walletOperation("Could not read the wallet of the P2PQKH addresses")
            case .absent: return
            case .found(let row): wallet = row
            }
            guard let networkRaw = (self.network ?? wallet.network)?.rawValue else {
                throw PlatformWalletError.walletOperation("No network to store the P2PQKH addresses under")
            }
            var rows: [P2pqkhAddressSlot: PersistentPlatformP2pqkhAddress] = [:]
            var slots: [Data: P2pqkhAddressSlot] = [:]
            for row in try fetchP2pqkhAddressRows(walletId: walletId, networkRaw: networkRaw) {
                let slot = P2pqkhAddressSlot(row)
                rows[slot] = row
                slots[row.addressHash] = slot
            }
            for entry in entries {
                if let holder = slots[entry.hash], holder != entry.slot {
                    throw PlatformWalletError.walletOperation("A P2PQKH address is stored at another slot")
                }
                let row: PersistentPlatformP2pqkhAddress
                if let stored = rows[entry.slot] {
                    guard stored.addressHash == entry.hash else {
                        throw PlatformWalletError.walletOperation("Another P2PQKH address is stored at a slot")
                    }
                    row = stored
                } else {
                    row = PersistentPlatformP2pqkhAddress(
                        networkRaw: networkRaw,
                        walletId: walletId,
                        accountIndex: entry.slot.accountIndex,
                        keyClass: entry.slot.keyClass,
                        keyType: entry.slot.keyType,
                        addressIndex: entry.slot.addressIndex,
                        addressHash: entry.hash)
                    backgroundContext.insert(row)
                    rows[entry.slot] = row
                    slots[entry.hash] = entry.slot
                }
                if let funds = entry.funds {
                    row.balance = funds.balance
                    row.nonce = funds.nonce
                    row.asOfHeight = funds.asOfHeight
                }
                if entry.used {
                    row.isUsed = true
                }
                row.lastUpdated = Date()
            }
            // endChangeset performs the atomic save with the round's other rows.
        }
    }

    /// Every post-quantum Platform address stored for `walletId`, as stored.
    /// Throws when the store cannot be read or no network is known, so the
    /// load fails rather than restoring a wallet that does not watch them.
    func loadWalletP2pqkhAddresses(walletId: Data) throws -> [P2pqkhAddressEntry] {
        try onQueue {
            guard let networkRaw = (self.network ?? walletNetwork(walletId: walletId))?.rawValue else {
                throw PlatformWalletError.walletOperation("No network to read the P2PQKH addresses of")
            }
            return try fetchP2pqkhAddressRows(walletId: walletId, networkRaw: networkRaw).map { row in
                var funds: P2pqkhAddressEntry.Funds?
                if let balance = row.balance, let nonce = row.nonce, let asOfHeight = row.asOfHeight {
                    funds = .init(balance: balance, nonce: nonce, asOfHeight: asOfHeight)
                }
                return P2pqkhAddressEntry(
                    slot: P2pqkhAddressSlot(row), hash: row.addressHash, funds: funds, used: row.isUsed)
            }
        }
    }

    /// Must be called on `serialQueue`.
    private func fetchP2pqkhAddressRows(
        walletId: Data, networkRaw: UInt32
    ) throws -> [PersistentPlatformP2pqkhAddress] {
        try backgroundContext.fetch(FetchDescriptor<PersistentPlatformP2pqkhAddress>(
            predicate: #Predicate { $0.networkRaw == networkRaw && $0.walletId == walletId }))
    }

    // MARK: - Identity snapshot structs

    /// Swift-side snapshot of the Rust `IdentityEntryFFI` with C
    /// strings + byte tuples already converted. The callback copies
    /// these out of the raw FFI struct before handing control to
    /// `persistIdentities` so the Rust-side free-loop can run
    /// immediately after the callback returns.
    struct IdentityEntrySnapshot {
        let identityId: Data
        let balance: UInt64
        let revision: UInt64
        /// `nil` for out-of-wallet (observed) identities — they have
        /// no derivation context. `Some(_)` mirrors the BIP-9 HD
        /// identity index used during registration.
        let identityIndex: UInt32?
        let label: String?
        let status: UInt8
        let walletId: Data?
        /// Confirmed DPNS labels owned by this identity, paired with
        /// their `acquired_at` Unix-millis timestamp (`0` when the
        /// source `Option<u64>` was `None`). Mirrors the parallel
        /// `dpns_names` / `dpns_names_acquired_at` arrays on
        /// `IdentityEntryFFI`. Empty when the identity has no settled
        /// labels.
        let dpnsNames: [(label: String, acquiredAt: UInt64)]
        /// DashPay profile snapshot — populated iff
        /// `IdentityEntryFFI.dashpay_profile_present == true`. `nil`
        /// means "no update for this flush" unless
        /// `dashpayProfileRemoved` is set. Inner fields are individually
        /// optional because every DashPay profile field but the
        /// implicit `$ownerId` is optional in the contract schema.
        let dashpayProfile: DashpayProfileSnapshot?
        /// Cached **contact** profiles for this identity — one per
        /// entry of the Rust `contact_profiles` map
        /// (`IdentityEntryFFI.contact_profiles`). Distinct from
        /// `dashpayProfile` (the owner's own profile): these are
        /// contacts' public profiles, keyed by the contact's identity
        /// id. Empty when no contact profile rode this flush. Each row is
        /// applied independently: a present one upserts, an
        /// `isPresent == false` tombstone deletes, and a contact simply
        /// missing from the array is left intact (no update).
        let contactProfiles: [ContactProfileSnapshot]
        /// `IdentityEntryFFI.dashpay_profile_removed`: the wallet keeps no own
        /// profile for the identity any more, so its stored row is deleted.
        var dashpayProfileRemoved = false
    }

    /// Owned snapshot of one `ContactProfileRowFFI` — the contact's
    /// identity id, the five public profile fields, and the
    /// `checked_at_ms` check time. Decouples every contained
    /// `String` / `Data` from the FFI heap so the callback can return
    /// immediately and the Rust side can run its free-loop. Same
    /// `*_present`-gated decode as `DashpayProfileSnapshot` plus the
    /// leading `contactIdentityId` key and trailing `checkedAtMs`.
    struct ContactProfileSnapshot {
        let contactIdentityId: Data
        /// `false` for a confirmed-absent contact (a tombstone row): the
        /// persist side emits one so the upsert can DELETE the stale row for
        /// a contact who removed their profile. `true` for a present profile
        /// (all fields below are authoritative).
        let isPresent: Bool
        let displayName: String?
        let bio: String?
        let publicMessage: String?
        let avatarUrl: String?
        /// 32-byte SHA-256 of the avatar binary. `nil` when the source
        /// `avatar_hash_present == false`.
        let avatarHash: Data?
        /// 8-byte DHash perceptual fingerprint. `nil` when the source
        /// `avatar_fingerprint_present == false`.
        let avatarFingerprint: Data?
        var corePaymentAddress: Data? = nil
        var platformPaymentAddress: Data? = nil
        var shieldedAddress: Data? = nil
        /// Wall-clock ms of the last check on the Rust side
        /// (`ContactProfileEntry.checked_at_ms`), which gates the next refetch.
        let checkedAtMs: UInt64
    }

    /// Owned snapshot of the `dashpay_profile_*` fields on
    /// `IdentityEntryFFI`. Decouples the lifetime of every contained
    /// `String` / `Data` from the FFI heap so the callback can
    /// return immediately and the Rust side can run its free-loop.
    struct DashpayProfileSnapshot {
        let displayName: String?
        let bio: String?
        let publicMessage: String?
        let avatarUrl: String?
        /// 32-byte SHA-256 of the avatar binary (DIP-15 `avatarHash`).
        /// `nil` when the source `avatar_hash_present == false` —
        /// disambiguates "no hash" from "all-zero hash" since the
        /// underlying byte array is zero-initialized either way.
        let avatarHash: Data?
        /// 8-byte DHash perceptual fingerprint (DIP-15
        /// `avatarFingerprint`). `nil` when the source
        /// `avatar_fingerprint_present == false`.
        let avatarFingerprint: Data?
        var corePaymentAddress: Data? = nil
        var platformPaymentAddress: Data? = nil
        var shieldedAddress: Data? = nil
    }

    /// Swift-side snapshot of `IdentityKeyEntryFFI` — public-key
    /// payload copied to owned `Data`, derivation breadcrumb +
    /// precomputed pubkey hash captured as scalars. Same rationale
    /// as `IdentityEntrySnapshot`: decouple lifetime from the
    /// callback window.
    struct IdentityKeyEntrySnapshot {
        let identityId: Data
        let keyId: UInt32
        let purpose: UInt8
        let securityLevel: UInt8
        let keyType: UInt8
        let readOnly: Bool
        let disabledAt: UInt64?
        /// Usage limit (protocol version 14): the credits the key may take
        /// from the identity over its whole lifetime. `nil` for a key
        /// without a budget.
        let totalBudget: UInt64?
        /// Usage limit (protocol version 14): the block time in
        /// milliseconds from which the key can no longer sign. `nil` for a
        /// key without an expiry.
        let expiresAt: UInt64?
        let publicKeyData: Data
        let publicKeyHash: Data
        /// Owning wallet if this key is derivable from one we control.
        let walletId: Data?
        /// `(identity_index, key_index)` slot, present when Rust gives the key
        /// one: registration and identity updates give an ECDSA key the slot
        /// they added it at, by its type alone; a key of the hardened tree or
        /// the P-384 tree (post-quantum, ML-KEM, ECDSA P-384, composite) gets
        /// one only from discovery and loading, after Rust derived the key of
        /// its type there and found it is the key. The breadcrumb path for the
        /// slot comes from Rust by key type, and the signer signs at it
        /// through Rust, which derives the key of the requested type there
        /// and signs only when it is the key (no secret crosses the FFI).
        let derivationIndices: (identityIndex: UInt32, keyIndex: UInt32)?
        /// Full ContractBounds projection mirrored from Rust:
        /// `nil` when the key has no bounds; `.singleContract` for
        /// kind=1; `.singleContractDocumentType` for kind=2;
        /// `.contractGroup` for kind=3. Carried so the SwiftData row
        /// preserves the doc-type name on round-trip (would
        /// otherwise be silently downgraded to `.singleContract` and
        /// break local DPP projections that read
        /// `identity.identityPublicKeys`) and so a group bound is not
        /// mistaken for a whole-contract one.
        let contractBounds: ManagedPlatformWallet.ContractBounds?
    }

    // MARK: - Watch-only Restore: Account Addresses

    /// Upsert `PersistentCoreAddress` rows for one account's address
    /// pool. Fires on wallet create (initial gap-limit fill), pool
    /// extension, and when SPV flips an address's `used` flag.
    ///
    /// Addresses are identified by their account and base58check string (the
    /// `#Unique` of `PersistentCoreAddress`): another account's row at the
    /// same address is neither moved here nor changed.
    /// Parent linkage uses the same lookup key as
    /// `persistAccount(walletId:spec:)` so the row reliably maps to
    /// the right `PersistentAccount`.
    /// Returns `true` iff the addresses were durably staged (or the account is a
    /// non-security-critical type whose transient misses stay tolerant). Returns
    /// `false` ONLY when an `IdentityInvitation` (type tag 5) account is missing —
    /// that account is registered at wallet-setup and its funding-index pool is the
    /// only durable record of the one-time voucher key's derivation index, so a
    /// miss is a genuine anomaly. Signaling it drives `store() -> Err`, which makes
    /// the pre-broadcast gate abort (preventing voucher-key reuse). For every other
    /// account type the tolerant skip is kept: a transient miss during ordinary
    /// address sync (e.g. a same-round, not-yet-committed first registration) must
    /// NOT roll back and wedge the whole persistence round.
    ///
    /// Also returns `false` when the account is one the open round reset (see
    /// `resetAccountAddressPools`) and it cannot be resolved here, by a miss
    /// or by a read that failed. The reset deletes at the commit every row of
    /// the account the round did not write again, so a skipped write would
    /// commit the account without the pool the round carries for it.
    ///
    /// Also returns `false` when a row of a PlatformPayment account cannot be
    /// read. Its address rows hold the balances, and a balance whose address
    /// has no row is skipped.
    func persistAccountAddresses(
        walletId: Data,
        accountKey: AccountLookupKey,
        entries: [CoreAddressEntrySnapshot]
    ) -> Bool {
        onQueue {
        // DIP-17 PlatformPayment pool addresses land in
        // `PersistentPlatformAddress` so they don't share a model with
        // Core-chain (base58check) addresses.
        let isPlatformPayment = accountKey.typeTag == 14
        if isPlatformPayment {
            do {
                if let account = try fetchAccountChecked(walletId: walletId, key: accountKey) {
                    try persistPlatformPaymentAddresses(
                        account: account,
                        walletId: walletId,
                        entries: entries
                    )
                }
                return true
            } catch {
                return false
            }
        }

        guard let account = fetchAccount(walletId: walletId, key: accountKey) else {
            if roundResetAccountKeys.contains(accountKey) {
                return false
            }
            return accountKey.typeTag != Self.identityInvitationTypeTag
        }

        // One emit carries a whole pool slice — thousands of entries on a
        // restore — so both per-entry lookups below are batched into
        // chunked `IN` fetches up front. Nothing the loop writes changes
        // which rows those fetches match (it inserts address rows only
        // for its own entries and never touches `PersistentTxo.address`),
        // so resolving them before the loop is equivalent.
        let addresses = Self.uniqueInOrder(entries.map(\.address))
        primeCoreAddressRows(walletId: walletId, addresses)
        let backfill = txosForAddressBackfill(addresses)

        for entry in entries {
            let address = entry.address
            let row: PersistentCoreAddress
            if let existing = coreAddressRow(walletId: walletId, account: account, address: address) {
                row = existing
            } else {
                row = PersistentCoreAddress(
                    address: entry.address,
                    publicKey: entry.publicKey,
                    keyType: entry.keyType,
                    poolTypeTag: entry.poolTypeTag,
                    addressIndex: entry.addressIndex,
                    derivationPath: entry.derivationPath,
                    isUsed: entry.isUsed,
                    walletId: walletId
                )
                backgroundContext.insert(row)
                row.account = account
                let key = CoreAddressKey(walletId: walletId, address: address)
                roundIndex?.coreAddresses[key, default: []].append(row)
            }
            // Written by this round, so a reset earlier in it keeps the row.
            roundResetCoreAddressRows[row.persistentModelID] = nil
            // Mutation path for both insert + update.
            row.publicKey = entry.publicKey
            row.keyType = entry.keyType
            row.poolTypeTag = entry.poolTypeTag
            row.addressIndex = entry.addressIndex
            row.derivationPath = entry.derivationPath
            row.isUsed = entry.isUsed
            row.lastUpdated = Date()

            // Backfill the `coreAddress` link on any TXOs that were
            // persisted before this address row existed. The SPV
            // pass can emit UTXOs for an address whose pool row
            // hasn't landed yet; in that case `upsertUtxo` skipped
            // the relationship and `record.coreAddress` stayed nil.
            // Without this sweep the storage-explorer's "Address
            // Row" field renders as "—" forever even though the
            // address row now exists. Avoid the SwiftData
            // optional-relationship-in-predicate gotcha by
            // filtering nil-coreAddress in Swift after the fetch.
            //
            // Candidates come from `txosForAddressBackfill` above. Another
            // wallet's coin at the same address is not this row's, and one
            // whose wallet is not known waits until its own reports it. Nor
            // is a coin of another account of this wallet. A coin of this
            // one that another account's row holds, from when the store kept
            // one row for both, moves here.
            for txo in backfillTxos(at: address, from: backfill) where txo.owningWalletId == walletId {
                if let owner = txo.account {
                    guard owner.persistentModelID == account.persistentModelID,
                          txo.coreAddress?.persistentModelID != row.persistentModelID else { continue }
                } else if txo.coreAddress != nil {
                    continue
                }
                txo.coreAddress = row
                // This write happened outside any keyed lookup, so
                // register the row: a later first-touch
                // `fetchTxoRow` for this outpoint would otherwise
                // run a store-only fetch and refresh the link away
                // (see `roundIndex`).
                roundIndex?.txosByOutpoint[txo.outpoint] = txo
            }
        }

        saveBackgroundContextIfNeeded(operation: "account_addresses", walletId: walletId)
        return true
        }  // onQueue
    }

    /// Reset the stored Core address pool of each account `keys` names: when
    /// the round commits, the account keeps only the `PersistentCoreAddress`
    /// rows the round wrote after this call, and every other row it had is
    /// deleted. Rust asks for it in the round that registers an outbound
    /// DashPay account. Rows are kept by account and address, so an account
    /// rebuilt under another xpub would otherwise keep the previous xpub's
    /// addresses beside the new ones. The account's highest-used indices describe the
    /// pool that is dropped, so they go back to "none" here; a usage delta
    /// later in the round sets them again.
    ///
    /// The rows are deleted at the commit and not here, so a row the new
    /// pool carries again (a rebuild from the same xpub) is written in
    /// place and keeps its TXO links. Deleting it here and inserting it
    /// again over the unique key would lose them.
    ///
    /// Throws to fail the round when the account cannot be read, and
    /// outside a changeset, where the delete could not roll back with the
    /// registration it belongs to. An account with no row has nothing
    /// stored to drop.
    func resetAccountAddressPools(walletId: Data, keys: [AccountLookupKey]) throws {
        try onQueue {
            guard inChangeset else {
                throw PlatformWalletError.walletOperation("An account pool reset requires a changeset")
            }
            for key in keys {
                guard let account = try fetchAccountChecked(walletId: walletId, key: key) else {
                    continue
                }
                roundResetAccountKeys.insert(key)
                account.externalHighestUsed = -1
                account.internalHighestUsed = -1
                for row in account.coreAddresses where !row.isDeleted {
                    roundResetCoreAddressRows[row.persistentModelID] = row
                }
            }
        }
    }

    /// Delete the rows `resetAccountAddressPools` parked that the round did
    /// not write again, in the round's own save. Each row's TXOs are
    /// unlinked first: `PersistentCoreAddress.txos` cascades on delete, and
    /// the coins and payment outputs recorded at a dropped address stay in
    /// the wallet's history. Must be called on `serialQueue`, before the
    /// round's save.
    private func deleteResetCoreAddressRows() {
        for row in roundResetCoreAddressRows.values where !row.isDeleted {
            for txo in row.txos {
                txo.coreAddress = nil
            }
            backgroundContext.delete(row)
        }
        roundResetCoreAddressRows = [:]
    }

    /// Largest key slice per bulk `IN` fetch: below SQLite's historical
    /// 999 bind-variable limit, so every chunk's predicate translates.
    static let bulkFetchChunkSize = 900

    /// Split `keys` into `bulkFetchChunkSize` slices for chunked `IN`
    /// fetches. Each slice is an `Array` because `#Predicate` translates
    /// `[T].contains` into SQL `IN` (a `Set` capture does not translate).
    static func chunked<T>(_ keys: [T], size: Int = bulkFetchChunkSize) -> [[T]] {
        stride(from: 0, to: keys.count, by: size).map {
            Array(keys[$0..<min($0 + size, keys.count)])
        }
    }

    /// `keys` without repeats, first occurrence kept, so `IN` lists stay
    /// minimal when one emit names an address more than once.
    static func uniqueInOrder<T: Hashable>(_ keys: [T]) -> [T] {
        var seen = Set<T>()
        return keys.filter { seen.insert($0).inserted }
    }

    /// Resolve the round's not-yet-touched `PersistentCoreAddress` keys in
    /// chunked store-only fetches and register each in `roundIndex` with the
    /// rows found, or none, exactly as `coreAddressRow` would on the key's
    /// first touch. A key in a chunk whose fetch threw is not registered, so
    /// it falls back to `coreAddressRow`'s own fetch.
    ///
    /// Only keys the index does not hold yet are fetched: a store-only fetch
    /// that matches an object the round already registered would refresh
    /// that object and discard its unsaved writes (see `roundIndex`). Without
    /// an index (outside a round, or a round that began dirty) this primes
    /// nothing and every lookup takes `coreAddressRow`'s pending-changes path.
    private func primeCoreAddressRows(walletId: Data, _ addresses: [String]) {
        guard roundIndex != nil else { return }
        let untouched = addresses.filter {
            roundIndex!.coreAddresses[CoreAddressKey(walletId: walletId, address: $0)] == nil
        }
        for chunk in Self.chunked(untouched) {
            var descriptor = FetchDescriptor<PersistentCoreAddress>(
                predicate: #Predicate { $0.walletId == walletId && chunk.contains($0.address) }
            )
            descriptor.includePendingChanges = false
            guard let rows = try? modelFetcher.fetch(descriptor, in: backgroundContext) else {
                continue
            }
            let byAddress = Dictionary(grouping: rows, by: \.address)
            for address in chunk {
                roundIndex!.coreAddresses[CoreAddressKey(walletId: walletId, address: address)] =
                    byAddress[address] ?? []
            }
        }
    }

    /// TXOs at each of `addresses`, for the `coreAddress` backfill in
    /// `persistAccountAddresses`, gathered by chunked `IN` fetches.
    ///
    /// Deliberately NOT a round-indexed store-only lookup: this joins TXOs
    /// by `address`, and the rows it returns are the same objects the
    /// outpoint-keyed hot path mutates — a store-only fetch here would
    /// refresh those objects and discard the round's unsaved writes (see
    /// `roundIndex`). So each fetch keeps the default pending-changes scan
    /// over the round's staged TXOs, once per chunk instead of once per
    /// address entry. `PersistentTxo.address` has no store index either,
    /// so the per-entry form also cost a full table scan per entry.
    private func txosForAddressBackfill(_ addresses: [String]) -> AddressBackfillTxos {
        var result = AddressBackfillTxos()
        for chunk in Self.chunked(addresses) {
            let descriptor = FetchDescriptor<PersistentTxo>(
                predicate: #Predicate { chunk.contains($0.address) }
            )
            if let txos = try? modelFetcher.fetch(descriptor, in: backgroundContext) {
                for txo in txos {
                    result.byAddress[txo.address, default: []].append(txo)
                }
            } else {
                result.unresolved.formUnion(chunk)
            }
        }
        return result
    }

    /// Prefetched backfill candidates, keyed by address. An address whose
    /// chunk fetch threw is `unresolved`.
    private struct AddressBackfillTxos {
        var byAddress: [String: [PersistentTxo]] = [:]
        var unresolved: Set<String> = []
    }

    /// Backfill candidates at `address`: the prefetched rows, or — when its
    /// chunk fetch threw — its own per-address fetch, so a failed chunk
    /// skips the backfill only for addresses whose own fetch fails too (the
    /// per-entry `try?` this replaced skipped one address per failure).
    private func backfillTxos(at address: String, from prefetched: AddressBackfillTxos) -> [PersistentTxo] {
        guard prefetched.unresolved.contains(address) else {
            return prefetched.byAddress[address] ?? []
        }
        let descriptor = FetchDescriptor<PersistentTxo>(
            predicate: #Predicate { $0.address == address }
        )
        return (try? modelFetcher.fetch(descriptor, in: backgroundContext)) ?? []
    }

    /// The `AccountTypeTagFFI::IdentityInvitation` discriminant. The invitation
    /// funding pool is the only durable record of the one-time voucher key's
    /// derivation index, so its persistence is treated as a hard gate (see
    /// `persistAccountAddresses`), unlike every other account type.
    private static let identityInvitationTypeTag: UInt32 = 5

    /// Upsert PlatformPayment entries into `PersistentPlatformAddress`.
    /// Called only when the address-emit target account is a DIP-17
    /// PlatformPayment account (type tag 14). The Rust side emits the
    /// DIP-0018 bech32m form in `entry.address`; we derive the
    /// 20-byte hash + address type here so BLAST balance updates
    /// (which arrive with `addressHash` only) can upsert the same row.
    /// Throws when a row cannot be read: writing it anew would store the
    /// address with no balance.
    private func persistPlatformPaymentAddresses(
        account: PersistentAccount,
        walletId: Data,
        entries: [CoreAddressEntrySnapshot]
    ) throws {
        // One chunked `IN` fetch per 900 entries instead of one fetch per
        // entry: there is no round index for this model, so each per-entry
        // fetch scanned every platform-address row the round had staged —
        // quadratic over a DIP-17 pool restore. Pending changes stay
        // included: with no index holding the round's staged rows, the
        // fetch itself must see them. A chunk whose fetch threw leaves its
        // addresses unresolved, and those fall back to a per-row fetch.
        var rowsByAddress: [String: PersistentPlatformAddress] = [:]
        var unresolved = Set<String>()
        for chunk in Self.chunked(Self.uniqueInOrder(entries.map(\.address))) {
            let descriptor = FetchDescriptor<PersistentPlatformAddress>(
                predicate: #Predicate { $0.walletId == walletId && chunk.contains($0.address) }
            )
            if let rows = try? modelFetcher.fetch(descriptor, in: backgroundContext) {
                for row in rows { rowsByAddress[row.address] = row }
            } else {
                unresolved.formUnion(chunk)
            }
        }

        for entry in entries {
            guard let (addressType, addressHash) =
                platformAddressComponents(fromBech32m: entry.address)
            else {
                continue
            }
            let address = entry.address
            if rowsByAddress[address] == nil, unresolved.remove(address) != nil {
                let descriptor = FetchDescriptor<PersistentPlatformAddress>(
                    predicate: #Predicate { $0.walletId == walletId && $0.address == address }
                )
                rowsByAddress[address] = try modelFetcher.fetch(descriptor, in: backgroundContext).first
            }
            let row: PersistentPlatformAddress
            if let existing = rowsByAddress[address] {
                row = existing
                row.addressType = addressType
                row.addressHash = addressHash
            } else {
                row = PersistentPlatformAddress(
                    address: entry.address,
                    addressType: addressType,
                    addressHash: addressHash,
                    publicKey: entry.publicKey,
                    accountIndex: account.accountIndex,
                    addressIndex: entry.addressIndex,
                    derivationPath: entry.derivationPath,
                    isUsed: entry.isUsed,
                    balance: 0,
                    nonce: 0,
                    walletId: walletId
                )
                backgroundContext.insert(row)
                // A repeat of this address later in `entries` must update
                // this staged row, as the per-entry pending-changes fetch did.
                rowsByAddress[address] = row
            }
            // Address-emit is authoritative for derivation metadata
            // and the used flag on first creation; we preserve any
            // later BLAST-driven balance/nonce updates by only
            // lowering `isUsed` if the emit says so explicitly and
            // we don't already have funds showing.
            row.publicKey = entry.publicKey
            row.accountIndex = account.accountIndex
            row.addressIndex = entry.addressIndex
            row.derivationPath = entry.derivationPath
            if entry.isUsed {
                row.isUsed = true
            } else if row.balance == 0 && row.nonce == 0 {
                row.isUsed = false
            }
            row.account = account
            row.lastUpdated = Date()
        }

        saveBackgroundContextIfNeeded(operation: "platform_payment_addresses", walletId: walletId)
    }

    /// Split a DIP-0018 bech32m platform address back into
    /// `(addressType, 20-byte hash)`. Returns nil on any decode
    /// failure or unexpected type byte. Type bytes follow
    /// DIP-0018: `0xb0` → P2PKH (stored as 0), `0x80` → P2SH
    /// (stored as 1).
    private func platformAddressComponents(
        fromBech32m address: String
    ) -> (addressType: UInt8, hash: Data)? {
        guard let decoded = Bech32m.decode(address.lowercased()),
              decoded.hrp == "dash" || decoded.hrp == "tdash",
              decoded.data.count == 21
        else {
            return nil
        }
        let typeByte = decoded.data[0]
        let hash = decoded.data.subdata(in: 1..<21)
        switch typeByte {
        case 0xb0: return (0, hash)
        case 0x80: return (1, hash)
        default: return nil
        }
    }

    /// Lookup key mirroring the identifying subset of
    /// `AccountSpecFFI` so the handler can locate the
    /// `PersistentAccount` row for address linkage. `standardTag` is
    /// included because a wallet can have both BIP44 (tag 0) and
    /// BIP32 (tag 1) Standard accounts at the same index — without
    /// disambiguating on `standardTag`, BIP32 addresses would be
    /// routed to the BIP44 row.
    struct AccountLookupKey: Hashable {
        let typeTag: UInt32
        let index: UInt32
        let standardTag: UInt8
        let registrationIndex: UInt32
        let keyClass: UInt32
        let userIdentityId: Data
        let friendIdentityId: Data
    }

    /// Snapshot of a `CoreAddressEntryFFI` with the C strings copied
    /// into Swift Strings so the callback can return before we touch
    /// the data.
    struct CoreAddressEntrySnapshot {
        let address: String
        let publicKey: Data
        /// `KeyTypeTagFFI` raw value (0 ECDSA / 1 BLS / 2 EdDSA);
        /// meaningful only when `publicKey` is non-empty.
        let keyType: UInt8
        let poolTypeTag: UInt8
        let addressIndex: UInt32
        let isUsed: Bool
        let derivationPath: String
    }

    private func fetchAccount(
        walletId: Data,
        key: AccountLookupKey
    ) -> PersistentAccount? {
        (try? fetchAccountChecked(walletId: walletId, key: key)) ?? nil
    }

    /// Throwing core of `fetchAccount`: `nil` is a successful miss, a read
    /// that fails throws. Read through `modelFetcher` so a test can fault it.
    private func fetchAccountChecked(
        walletId: Data,
        key: AccountLookupKey
    ) throws -> PersistentAccount? {
        let typeTag = key.typeTag
        let index = key.index
        let descriptor = FetchDescriptor<PersistentAccount>(
            predicate: #Predicate {
                $0.wallet.walletId == walletId
                    && $0.accountType == typeTag
                    && $0.accountIndex == index
            }
        )
        return try modelFetcher.fetch(descriptor, in: backgroundContext).first { acc in
            acc.standardTag == key.standardTag
                && acc.registrationIndex == key.registrationIndex
                && acc.keyClass == key.keyClass
                && acc.userIdentityId == key.userIdentityId
                && acc.friendIdentityId == key.friendIdentityId
        }
    }

    // MARK: - Watch-only Restore: Wallet Metadata

    // MARK: - Shielded persistence (Orchard)

    /// One incoming shielded-note row from
    /// `ShieldedChangeSet::notes_saved`. Decoupled from
    /// `ShieldedNoteFFI` so the trampoline can copy bytes out
    /// before this method runs on `onQueue`.
    struct ShieldedNoteSnapshot {
        let walletId: Data
        let accountIndex: UInt32
        let position: UInt64
        let cmx: Data
        let nullifier: Data
        let blockHeight: UInt64
        let isSpent: Bool
        let value: UInt64
        let noteData: Data
    }

    /// Upsert a batch of decrypted shielded notes by `nullifier`.
    /// Re-saves with the same nullifier overwrite the existing
    /// row in place — Orchard nullifiers are globally unique —
    /// except that a re-save never clears `isSpent` (see
    /// `ShieldedChangeSet::notes_saved`): a sync pass can deliver a
    /// note unspent after a concurrent send's round marked it spent.
    /// The existing-row read is what keeps that flag, so a read that
    /// fails throws and fails the round rather than inserting the
    /// incoming copy over a row it couldn't see.
    func persistShieldedNotes(walletId: Data, snapshots: [ShieldedNoteSnapshot]) throws {
        try onQueue {
            for snap in snapshots {
                let nf = snap.nullifier
                let predicate = #Predicate<PersistentShieldedNote> { $0.nullifier == nf }
                var descriptor = FetchDescriptor<PersistentShieldedNote>(predicate: predicate)
                descriptor.fetchLimit = 1
                if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                    existing.walletId = snap.walletId
                    existing.accountIndex = snap.accountIndex
                    existing.position = snap.position
                    existing.cmx = snap.cmx
                    existing.blockHeight = snap.blockHeight
                    existing.isSpent = existing.isSpent || snap.isSpent
                    existing.value = snap.value
                    existing.noteData = snap.noteData
                    existing.lastUpdated = Date()
                } else {
                    let row = PersistentShieldedNote(
                        walletId: snap.walletId,
                        accountIndex: snap.accountIndex,
                        position: snap.position,
                        cmx: snap.cmx,
                        nullifier: snap.nullifier,
                        blockHeight: snap.blockHeight,
                        isSpent: snap.isSpent,
                        value: snap.value,
                        noteData: snap.noteData
                    )
                    backgroundContext.insert(row)
                }
            }
            saveBackgroundContextIfNeeded(operation: "shielded_notes", walletId: walletId)
        }
    }

    /// One outgoing (sent) shielded-note row from
    /// `ShieldedChangeSet::outgoing_notes`. Decoupled from
    /// `ShieldedOutgoingNoteFFI` so the trampoline can copy the
    /// `recipient` / `memo` bytes out before this method runs on
    /// `onQueue` (the Rust pointers are only valid for the callback
    /// window).
    struct ShieldedOutgoingNoteSnapshot {
        let walletId: Data
        let accountIndex: UInt32
        let cmx: Data
        let recipient: Data
        let value: UInt64
        let memo: Data
        let blockHeight: UInt64
    }

    /// Upsert a batch of OVK-recovered outgoing (sent) notes by
    /// `(walletId, accountIndex, cmx)`. Append-only send history with
    /// no spend / nullifier state; re-persisting the same `cmx`
    /// (a re-scan) overwrites the existing row in place.
    func persistShieldedOutgoingNotes(walletId: Data, snapshots: [ShieldedOutgoingNoteSnapshot]) throws {
        try onQueue {
            for snap in snapshots {
                let wid = snap.walletId
                let acct = snap.accountIndex
                let cmx = snap.cmx
                let predicate = #Predicate<PersistentShieldedOutgoingNote> {
                    $0.walletId == wid && $0.accountIndex == acct && $0.cmx == cmx
                }
                var descriptor = FetchDescriptor<PersistentShieldedOutgoingNote>(
                    predicate: predicate
                )
                descriptor.fetchLimit = 1
                if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                    existing.recipient = snap.recipient
                    existing.value = snap.value
                    existing.memo = snap.memo
                    existing.blockHeight = snap.blockHeight
                    existing.lastUpdated = Date()
                } else {
                    let row = PersistentShieldedOutgoingNote(
                        walletId: snap.walletId,
                        accountIndex: snap.accountIndex,
                        cmx: snap.cmx,
                        recipient: snap.recipient,
                        value: snap.value,
                        memo: snap.memo,
                        blockHeight: snap.blockHeight
                    )
                    backgroundContext.insert(row)
                }
            }
            saveBackgroundContextIfNeeded(operation: "shielded_outgoing_notes", walletId: walletId)
        }
    }

    /// One derived activity-log row from
    /// `ShieldedChangeSet::activity_entries`. Decoupled from
    /// `ShieldedActivityFFI` so the trampoline copies the pointer-backed
    /// fields out before this runs on `onQueue` (the Rust pointers are
    /// only valid for the callback window).
    struct ShieldedActivitySnapshot {
        let walletId: Data
        let accountIndex: UInt32
        let entryId: Data
        let kindTag: Int
        let direction: Int
        let status: Int
        let amount: UInt64
        let fee: UInt64
        let hasFee: Bool
        let blockHeight: UInt64
        let hasBlockHeight: Bool
        let createdAtMs: UInt64
        /// Chain-order key (commitment-tree position) when
        /// `hasMinNotePosition` — orders scan-derived restored entries
        /// whose date/height are unknown. See `PersistentShieldedActivity`.
        let minNotePosition: UInt64
        let hasMinNotePosition: Bool
        let identityId: Data
        let counterparty: Data
        let memo: Data
        let noteCmxs: Data
        let spentNullifiers: Data
    }

    /// Upsert a batch of derived activity entries by
    /// `(walletId, accountIndex, entryId)`. Re-persisting the same
    /// `entryId` refines the existing row in place: a `Pending` row flips
    /// to `Confirmed`/`Failed`, and a scan-derived `ShieldedSpend` can be
    /// upgraded to a richer kind (the Rust side re-emits the same id).
    func persistShieldedActivity(walletId: Data, snapshots: [ShieldedActivitySnapshot]) throws {
        try onQueue {
            for snap in snapshots {
                let wid = snap.walletId
                let acct = snap.accountIndex
                let eid = snap.entryId
                let predicate = #Predicate<PersistentShieldedActivity> {
                    $0.walletId == wid && $0.accountIndex == acct && $0.entryId == eid
                }
                var descriptor = FetchDescriptor<PersistentShieldedActivity>(predicate: predicate)
                descriptor.fetchLimit = 1
                if let existing = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                    existing.kindTag = snap.kindTag
                    existing.direction = snap.direction
                    existing.status = snap.status
                    existing.amount = snap.amount
                    existing.fee = snap.fee
                    existing.hasFee = snap.hasFee
                    existing.blockHeight = snap.blockHeight
                    existing.hasBlockHeight = snap.hasBlockHeight
                    existing.createdAtMs = snap.createdAtMs
                    existing.minNotePosition = snap.minNotePosition
                    existing.hasMinNotePosition = snap.hasMinNotePosition
                    existing.identityId = snap.identityId
                    existing.counterparty = snap.counterparty
                    existing.memo = snap.memo
                    existing.noteCmxs = snap.noteCmxs
                    existing.spentNullifiers = snap.spentNullifiers
                    existing.lastUpdated = Date()
                } else {
                    let row = PersistentShieldedActivity(
                        walletId: snap.walletId,
                        accountIndex: snap.accountIndex,
                        entryId: snap.entryId,
                        kindTag: snap.kindTag,
                        direction: snap.direction,
                        status: snap.status,
                        amount: snap.amount,
                        fee: snap.fee,
                        hasFee: snap.hasFee,
                        blockHeight: snap.blockHeight,
                        hasBlockHeight: snap.hasBlockHeight,
                        createdAtMs: snap.createdAtMs,
                        minNotePosition: snap.minNotePosition,
                        hasMinNotePosition: snap.hasMinNotePosition,
                        identityId: snap.identityId,
                        counterparty: snap.counterparty,
                        memo: snap.memo,
                        noteCmxs: snap.noteCmxs,
                        spentNullifiers: snap.spentNullifiers
                    )
                    backgroundContext.insert(row)
                }
            }
            saveBackgroundContextIfNeeded(operation: "shielded_activity", walletId: walletId)
        }
    }

    /// Mark notes as spent by nullifier. A note with no row is skipped; one
    /// that cannot be read throws, or the next launch would offer it again.
    func persistShieldedNullifiersSpent(
        walletId: Data,
        entries: [(walletId: Data, accountIndex: UInt32, nullifier: Data)]
    ) throws {
        try onQueue {
            for entry in entries {
                let nf = entry.nullifier
                let predicate = #Predicate<PersistentShieldedNote> { $0.nullifier == nf }
                var descriptor = FetchDescriptor<PersistentShieldedNote>(predicate: predicate)
                descriptor.fetchLimit = 1
                if let row = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                    if !row.isSpent {
                        row.isSpent = true
                        row.lastUpdated = Date()
                    }
                }
            }
            saveBackgroundContextIfNeeded(operation: "shielded_spent_nullifiers", walletId: walletId)
        }
    }

    /// Upsert per-subwallet sync watermarks.
    func persistShieldedSyncedIndices(
        walletId: Data,
        entries: [(walletId: Data, accountIndex: UInt32, lastSyncedIndex: UInt64)]
    ) throws {
        try onQueue {
            for entry in entries {
                let row = try ensureShieldedSyncStateRow(
                    walletId: entry.walletId,
                    accountIndex: entry.accountIndex
                )
                // Stored as handed over: Rust advances it, and rewinds it to
                // 0 for a resync.
                row.lastSyncedIndex = entry.lastSyncedIndex
                row.lastUpdated = Date()
            }
            saveBackgroundContextIfNeeded(operation: "shielded_sync_indices", walletId: walletId)
        }
    }

    /// Upsert per-subwallet Orchard viewing keys (raw 96-byte FVK
    /// encodings). Fired once per seed-backed bind; the FVK for a
    /// subwallet never changes on a network, so re-persists are
    /// byte-identical upserts.
    func persistShieldedViewingKeys(
        walletId: Data,
        entries: [(walletId: Data, accountIndex: UInt32, fvkBytes: Data)]
    ) throws {
        try onQueue {
            for entry in entries {
                guard entry.fvkBytes.count == 96 else { continue }
                let rowWalletId = entry.walletId
                let rowAccountIndex = entry.accountIndex
                let predicate = #Predicate<PersistentShieldedViewingKey> { row in
                    row.walletId == rowWalletId && row.accountIndex == rowAccountIndex
                }
                var descriptor = FetchDescriptor<PersistentShieldedViewingKey>(
                    predicate: predicate
                )
                descriptor.fetchLimit = 1
                if let row = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
                    if row.fvkBytes != entry.fvkBytes {
                        row.fvkBytes = entry.fvkBytes
                        row.lastUpdated = Date()
                    }
                } else {
                    backgroundContext.insert(
                        PersistentShieldedViewingKey(
                            walletId: rowWalletId,
                            accountIndex: rowAccountIndex,
                            fvkBytes: entry.fvkBytes
                        )
                    )
                }
            }
            saveBackgroundContextIfNeeded(operation: "shielded_viewing_keys", walletId: walletId)
        }
    }

    /// Fetch-or-create a `PersistentShieldedSyncState` row for
    /// `(walletId, accountIndex)`. Caller must be on `onQueue`.
    private func ensureShieldedSyncStateRow(
        walletId: Data,
        accountIndex: UInt32
    ) throws -> PersistentShieldedSyncState {
        let predicate = #Predicate<PersistentShieldedSyncState> { row in
            row.walletId == walletId && row.accountIndex == accountIndex
        }
        var descriptor = FetchDescriptor<PersistentShieldedSyncState>(predicate: predicate)
        descriptor.fetchLimit = 1
        if let row = try modelFetcher.fetch(descriptor, in: backgroundContext).first {
            return row
        }
        let row = PersistentShieldedSyncState(
            walletId: walletId,
            accountIndex: accountIndex
        )
        backgroundContext.insert(row)
        return row
    }

    /// Wallet ids belonging to the handler's bound network, used to
    /// scope the shielded loaders the same way `loadWalletList()` scopes
    /// its wallet fetch. Returns `nil` when the handler has no bound
    /// network (legacy callers that haven't threaded `network` through),
    /// signalling "don't filter" so those paths keep their pre-refactor
    /// cross-network behavior. Caller must be on `onQueue`.
    private func inNetworkWalletIds() -> Set<Data>? {
        guard let network = self.network else { return nil }
        let raw = network.rawValue
        let descriptor = FetchDescriptor<PersistentWallet>(
            predicate: #Predicate { $0.networkRaw == raw }
        )
        let wallets = (try? backgroundContext.fetch(descriptor)) ?? []
        return Set(wallets.map { $0.walletId })
    }

    /// Build the host-allocated `ShieldedNoteRestoreFFI` array Rust
    /// reads at boot. The allocation is tracked in
    /// `shieldedLoadAllocations` and freed by
    /// `loadShieldedNotesFree` once Rust hands the pointer back.
    func loadShieldedNotes() -> (
        entries: UnsafePointer<ShieldedNoteRestoreFFI>?,
        count: Int,
        errored: Bool
    ) {
        var resultEntries: UnsafePointer<ShieldedNoteRestoreFFI>?
        var resultCount: Int = 0
        var resultErrored = false
        onQueue {
            let descriptor = FetchDescriptor<PersistentShieldedNote>()
            var rows: [PersistentShieldedNote]
            do {
                rows = try backgroundContext.fetch(descriptor)
            } catch {
                resultErrored = true
                return
            }
            // Scope to the handler's bound network so a per-network
            // manager never rehydrates another network's shielded notes
            // (the commitment tree DB is network-scoped). `nil` ids =>
            // no bound network => no filtering.
            if let inNetworkIds = self.inNetworkWalletIds() {
                rows = rows.filter { inNetworkIds.contains($0.walletId) }
            }
            if rows.isEmpty {
                return
            }
            let allocation = ShieldedLoadAllocation()
            // Allocate the entries buffer up front; populate slots
            // one by one and track `entriesInitialized` so a
            // mid-loop bail-out can deinit only the populated
            // slots. (Today nothing fails in this loop, but
            // matching the existing `LoadAllocation` pattern keeps
            // future field additions safe.)
            let buf = UnsafeMutablePointer<ShieldedNoteRestoreFFI>.allocate(capacity: rows.count)
            allocation.entries = buf
            allocation.entriesCount = rows.count
            // `written` is the next free slot in `buf`; we increment it
            // only after a row's struct is fully populated, so the
            // returned prefix `[0..written)` is contiguous initialized
            // memory regardless of how many rows are skipped by the
            // length guards below. Indexing by `rows.enumerated()`'s
            // `idx` here would leave gaps when an early row is skipped
            // and Rust would read uninitialized bytes off the
            // `slice::from_raw_parts(ptr, count)` it builds in
            // `FFIPersister::load`.
            var written = 0
            for row in rows {
                guard row.walletId.count == 32 else { continue }
                guard row.cmx.count == 32 else { continue }
                guard row.nullifier.count == 32 else { continue }
                let noteDataBuf = UnsafeMutablePointer<UInt8>.allocate(capacity: row.noteData.count)
                row.noteData.copyBytes(to: noteDataBuf, count: row.noteData.count)
                allocation.scalarBuffers.append((noteDataBuf, row.noteData.count))

                var walletIdTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                row.walletId.withUnsafeBytes { src in
                    Swift.withUnsafeMutableBytes(of: &walletIdTuple) { dst in
                        dst.copyMemory(from: src)
                    }
                }
                var cmxTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                row.cmx.withUnsafeBytes { src in
                    Swift.withUnsafeMutableBytes(of: &cmxTuple) { dst in
                        dst.copyMemory(from: src)
                    }
                }
                var nullifierTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                row.nullifier.withUnsafeBytes { src in
                    Swift.withUnsafeMutableBytes(of: &nullifierTuple) { dst in
                        dst.copyMemory(from: src)
                    }
                }
                buf[written] = ShieldedNoteRestoreFFI(
                    wallet_id: walletIdTuple,
                    account_index: row.accountIndex,
                    position: row.position,
                    cmx: cmxTuple,
                    nullifier: nullifierTuple,
                    block_height: row.blockHeight,
                    is_spent: row.isSpent ? 1 : 0,
                    value: row.value,
                    note_data_ptr: UnsafePointer(noteDataBuf),
                    note_data_len: UInt(row.noteData.count)
                )
                written += 1
                allocation.entriesInitialized = written
            }
            let entriesPtr = UnsafePointer(buf)
            shieldedLoadAllocations[UnsafeRawPointer(entriesPtr)] = allocation
            resultEntries = entriesPtr
            resultCount = written
        }
        return (resultEntries, resultCount, resultErrored)
    }

    func loadShieldedNotesFree(entries: UnsafeRawPointer?) {
        onQueue {
            guard let entries = entries,
                  let allocation = shieldedLoadAllocations.removeValue(forKey: entries) else {
                return
            }
            allocation.release()
        }
    }

    /// Build the host-allocated `ShieldedOutgoingNoteRestoreFFI`
    /// array Rust reads at boot. Same allocation pattern as
    /// `loadShieldedNotes` — the entries buffer plus a per-row
    /// heap `memo` byte buffer each entry's `memo_ptr` references.
    /// Tracked in `shieldedOutgoingNoteLoadAllocations` and freed by
    /// `loadShieldedOutgoingNotesFree` once Rust hands the pointer
    /// back.
    func loadShieldedOutgoingNotes() -> (
        entries: UnsafePointer<ShieldedOutgoingNoteRestoreFFI>?,
        count: Int,
        errored: Bool
    ) {
        var resultEntries: UnsafePointer<ShieldedOutgoingNoteRestoreFFI>?
        var resultCount: Int = 0
        var resultErrored = false
        onQueue {
            let descriptor = FetchDescriptor<PersistentShieldedOutgoingNote>()
            var rows: [PersistentShieldedOutgoingNote]
            do {
                rows = try backgroundContext.fetch(descriptor)
            } catch {
                resultErrored = true
                return
            }
            // Scope to the handler's bound network so a per-network
            // manager never rehydrates another network's send history
            // (the commitment tree DB is network-scoped). `nil` ids =>
            // no bound network => no filtering.
            if let inNetworkIds = self.inNetworkWalletIds() {
                rows = rows.filter { inNetworkIds.contains($0.walletId) }
            }
            if rows.isEmpty {
                return
            }
            let allocation = ShieldedOutgoingNoteLoadAllocation()
            let buf = UnsafeMutablePointer<ShieldedOutgoingNoteRestoreFFI>.allocate(
                capacity: rows.count
            )
            allocation.entries = buf
            allocation.entriesCount = rows.count
            // Same `written`-counter discipline as `loadShieldedNotes`:
            // increment only after a slot is fully populated so the
            // returned prefix `[0..written)` is contiguous initialized
            // memory even when malformed rows are skipped.
            var written = 0
            for row in rows {
                guard row.walletId.count == 32 else { continue }
                guard row.cmx.count == 32 else { continue }
                // `recipient` is a fixed 43-byte raw Orchard address.
                // A wrong-length blob is a corrupt row — skip it (with
                // a log) rather than zero-padding it into a wrong
                // address. Mirrors the Rust persist side, which rejects
                // non-43-byte recipients before they reach SwiftData.
                guard row.recipient.count == 43 else {
                    SDKLogger.event(
                        "persistence_shielded_outgoing_row_skipped",
                        category: .persistence,
                        severity: .warning,
                        fields: [
                            "actual_length": .integer(Int64(row.recipient.count)),
                            "expected_length": .integer(43),
                            "reason": .publicText("malformed_recipient"),
                        ]
                    )
                    continue
                }
                let memoBuf = UnsafeMutablePointer<UInt8>.allocate(capacity: row.memo.count)
                if row.memo.count > 0 {
                    row.memo.copyBytes(to: memoBuf, count: row.memo.count)
                }
                allocation.scalarBuffers.append((memoBuf, row.memo.count))

                var walletIdTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                copyBytes(row.walletId, into: &walletIdTuple)
                var cmxTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                copyBytes(row.cmx, into: &cmxTuple)
                // `recipient` is a 43-byte raw Orchard address; the C
                // field imports as a 43-element tuple. The length guard
                // above guarantees exactly 43 bytes, so this is a full
                // copy via the shared fixed-tuple writer.
                var recipientTuple: FFIByteTuple43 = ffiByteTuple43Zero
                copyBytes(row.recipient, into: &recipientTuple)
                buf[written] = ShieldedOutgoingNoteRestoreFFI(
                    wallet_id: walletIdTuple,
                    account_index: row.accountIndex,
                    cmx: cmxTuple,
                    recipient: recipientTuple,
                    value: row.value,
                    block_height: row.blockHeight,
                    memo_ptr: UnsafePointer(memoBuf),
                    memo_len: UInt(row.memo.count)
                )
                written += 1
                allocation.entriesInitialized = written
            }
            let entriesPtr = UnsafePointer(buf)
            shieldedOutgoingNoteLoadAllocations[UnsafeRawPointer(entriesPtr)] = allocation
            resultEntries = entriesPtr
            resultCount = written
        }
        return (resultEntries, resultCount, resultErrored)
    }

    func loadShieldedOutgoingNotesFree(entries: UnsafeRawPointer?) {
        onQueue {
            guard let entries = entries,
                  let allocation = shieldedOutgoingNoteLoadAllocations.removeValue(forKey: entries)
            else {
                return
            }
            allocation.release()
        }
    }

    /// Build the host-allocated `ShieldedActivityRestoreFFI` array Rust
    /// reads at boot so the scan deriver's dedupe set includes every
    /// persisted entry (a rich live entry is never clobbered by a
    /// re-derivation). Same allocation / `written`-counter discipline as
    /// `loadShieldedOutgoingNotes`; each row's four pointer-backed fields
    /// (counterparty / memo / cmx + nullifier arrays) reference per-row
    /// byte buffers tracked in the allocation.
    func loadShieldedActivity() -> (
        entries: UnsafePointer<ShieldedActivityRestoreFFI>?,
        count: Int,
        errored: Bool
    ) {
        var resultEntries: UnsafePointer<ShieldedActivityRestoreFFI>?
        var resultCount: Int = 0
        var resultErrored = false
        onQueue {
            let descriptor = FetchDescriptor<PersistentShieldedActivity>()
            var rows: [PersistentShieldedActivity]
            do {
                rows = try backgroundContext.fetch(descriptor)
            } catch {
                resultErrored = true
                return
            }
            if let inNetworkIds = self.inNetworkWalletIds() {
                rows = rows.filter { inNetworkIds.contains($0.walletId) }
            }
            if rows.isEmpty {
                return
            }
            let allocation = ShieldedActivityLoadAllocation()
            let buf = UnsafeMutablePointer<ShieldedActivityRestoreFFI>.allocate(
                capacity: rows.count
            )
            allocation.entries = buf
            allocation.entriesCount = rows.count
            var written = 0
            for row in rows {
                guard row.walletId.count == 32, row.entryId.count == 32 else { continue }
                // Exact conversion, not truncating: a stored tag outside
                // u8 range (corruption / unmigrated future tag) must NOT
                // wrap into a different valid-looking discriminant (256 →
                // 0 = Shield/In/Pending) — that would bypass Rust's
                // unknown-tag fallback. Drop the row instead.
                guard let kindTagU8 = UInt8(exactly: row.kindTag),
                      let directionU8 = UInt8(exactly: row.direction),
                      let statusU8 = UInt8(exactly: row.status) else {
                    continue
                }

                // Per-row variable-length buffers: counterparty, memo,
                // noteCmxs, spentNullifiers. Allocate each and retain a
                // pointer in `scalarBuffers` so `release()` frees them.
                func makeBuffer(_ data: Data) -> (UnsafeMutablePointer<UInt8>, Int) {
                    let n = data.count
                    let p = UnsafeMutablePointer<UInt8>.allocate(capacity: max(n, 1))
                    if n > 0 { data.copyBytes(to: p, count: n) }
                    allocation.scalarBuffers.append((p, n))
                    return (p, n)
                }
                let (cpPtr, cpLen) = makeBuffer(row.counterparty)
                let (memoPtr, memoLen) = makeBuffer(row.memo)
                let (cmxPtr, cmxLen) = makeBuffer(row.noteCmxs)
                let (nfPtr, nfLen) = makeBuffer(row.spentNullifiers)

                var walletIdTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                copyBytes(row.walletId, into: &walletIdTuple)
                var entryIdTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                copyBytes(row.entryId, into: &entryIdTuple)
                var identityTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                if row.identityId.count == 32 {
                    copyBytes(row.identityId, into: &identityTuple)
                }
                buf[written] = ShieldedActivityRestoreFFI(
                    wallet_id: walletIdTuple,
                    account_index: row.accountIndex,
                    entry_id: entryIdTuple,
                    kind_tag: kindTagU8,
                    direction: directionU8,
                    status: statusU8,
                    amount: row.amount,
                    fee: row.fee,
                    has_fee: row.hasFee ? 1 : 0,
                    block_height: row.blockHeight,
                    has_block_height: row.hasBlockHeight ? 1 : 0,
                    created_at_ms: row.createdAtMs,
                    min_note_position: row.minNotePosition,
                    has_min_note_position: row.hasMinNotePosition ? 1 : 0,
                    identity_id: identityTuple,
                    has_identity_id: row.identityId.count == 32 ? 1 : 0,
                    counterparty_ptr: cpLen > 0 ? UnsafePointer(cpPtr) : nil,
                    counterparty_len: UInt(cpLen),
                    memo_ptr: memoLen > 0 ? UnsafePointer(memoPtr) : nil,
                    memo_len: UInt(memoLen),
                    // A persisted blob that isn't a whole number of
                    // 32-byte elements is corrupt — drop the linkage
                    // (count 0, null ptr) rather than silently truncating
                    // trailing bytes into a wrong-but-plausible array.
                    note_cmxs_ptr: cmxLen > 0 && cmxLen % 32 == 0 ? UnsafePointer(cmxPtr) : nil,
                    note_cmxs_count: cmxLen % 32 == 0 ? UInt(cmxLen / 32) : 0,
                    spent_nullifiers_ptr: nfLen > 0 && nfLen % 32 == 0 ? UnsafePointer(nfPtr) : nil,
                    spent_nullifiers_count: nfLen % 32 == 0 ? UInt(nfLen / 32) : 0
                )
                written += 1
                allocation.entriesInitialized = written
            }
            let entriesPtr = UnsafePointer(buf)
            shieldedActivityLoadAllocations[UnsafeRawPointer(entriesPtr)] = allocation
            resultEntries = entriesPtr
            resultCount = written
        }
        return (resultEntries, resultCount, resultErrored)
    }

    func loadShieldedActivityFree(entries: UnsafeRawPointer?) {
        onQueue {
            guard let entries = entries,
                  let allocation = shieldedActivityLoadAllocations.removeValue(forKey: entries)
            else {
                return
            }
            allocation.release()
        }
    }

    /// Build the host-allocated `ShieldedSubwalletSyncStateFFI`
    /// array Rust reads at boot. Same allocation pattern as
    /// `loadShieldedNotes`.
    func loadShieldedSyncStates() -> (
        entries: UnsafePointer<ShieldedSubwalletSyncStateFFI>?,
        count: Int,
        errored: Bool
    ) {
        var resultEntries: UnsafePointer<ShieldedSubwalletSyncStateFFI>?
        var resultCount: Int = 0
        var resultErrored = false
        onQueue {
            let descriptor = FetchDescriptor<PersistentShieldedSyncState>()
            var rows: [PersistentShieldedSyncState]
            do {
                rows = try backgroundContext.fetch(descriptor)
            } catch {
                resultErrored = true
                return
            }
            // Same network scoping as `loadShieldedNotes` — keep both
            // loaders consistent so a per-network manager doesn't restore
            // foreign-network sync watermarks.
            if let inNetworkIds = self.inNetworkWalletIds() {
                rows = rows.filter { inNetworkIds.contains($0.walletId) }
            }
            if rows.isEmpty {
                return
            }
            let allocation = ShieldedSyncStateLoadAllocation()
            let buf = UnsafeMutablePointer<ShieldedSubwalletSyncStateFFI>.allocate(
                capacity: rows.count
            )
            allocation.entries = buf
            allocation.entriesCount = rows.count
            // Same `written`-counter pattern as `loadShieldedNotes`:
            // skip malformed rows without leaving holes in the
            // contiguous prefix Rust will read.
            var written = 0
            for row in rows {
                guard row.walletId.count == 32 else { continue }
                var walletIdTuple: FFIByteTuple32 = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                row.walletId.withUnsafeBytes { src in
                    Swift.withUnsafeMutableBytes(of: &walletIdTuple) { dst in
                        dst.copyMemory(from: src)
                    }
                }
                buf[written] = ShieldedSubwalletSyncStateFFI(
                    wallet_id: walletIdTuple,
                    account_index: row.accountIndex,
                    last_synced_index: row.lastSyncedIndex
                )
                written += 1
                allocation.entriesInitialized = written
            }
            let entriesPtr = UnsafePointer(buf)
            shieldedSyncStateLoadAllocations[UnsafeRawPointer(entriesPtr)] = allocation
            resultEntries = entriesPtr
            resultCount = written
        }
        return (resultEntries, resultCount, resultErrored)
    }

    func loadShieldedSyncStatesFree(entries: UnsafeRawPointer?) {
        onQueue {
            guard let entries = entries,
                  let allocation = shieldedSyncStateLoadAllocations.removeValue(forKey: entries)
            else {
                return
            }
            allocation.release()
        }
    }

    /// Build the host-allocated `ShieldedViewingKeyRestoreFFI` array
    /// Rust reads at boot so `bind_shielded_from_persisted` can rebind
    /// without a mnemonic resolve. Same allocation pattern (and
    /// network scoping) as `loadShieldedSyncStates`.
    func loadShieldedViewingKeys() -> (
        entries: UnsafePointer<ShieldedViewingKeyRestoreFFI>?,
        count: Int,
        errored: Bool
    ) {
        var resultEntries: UnsafePointer<ShieldedViewingKeyRestoreFFI>?
        var resultCount: Int = 0
        var resultErrored = false
        onQueue {
            let descriptor = FetchDescriptor<PersistentShieldedViewingKey>()
            var rows: [PersistentShieldedViewingKey]
            do {
                rows = try backgroundContext.fetch(descriptor)
            } catch {
                resultErrored = true
                return
            }
            // Same network scoping as the other shielded loaders — the
            // FVK embeds the coin type, so serving another network's
            // rows would fail the Rust-side bind, not corrupt it, but
            // the loaders stay consistent regardless.
            if let inNetworkIds = self.inNetworkWalletIds() {
                rows = rows.filter { inNetworkIds.contains($0.walletId) }
            }
            if rows.isEmpty {
                return
            }
            // Fail closed on a present-but-malformed row, BEFORE any
            // allocation: silently skipping it (the sync-state
            // loader's pattern) would make Rust see the account as
            // "no persisted key" and fall back to a mnemonic resolve,
            // masking persistence corruption — the exact opposite of
            // `bind_shielded_from_persisted`'s documented contract,
            // which surfaces a malformed row as an error.
            if let bad = rows.first(where: {
                $0.walletId.count != 32 || $0.fvkBytes.count != 96
            }) {
                SDKLogger.event(
                    "persistence_shielded_viewing_key_load_failed",
                    category: .persistence,
                    severity: .error,
                    fields: [
                        "fvk_length": .integer(Int64(bad.fvkBytes.count)),
                        "reason": .publicText("corrupt_row"),
                        "wallet_id_length": .integer(Int64(bad.walletId.count)),
                    ]
                )
                resultErrored = true
                return
            }
            let allocation = ShieldedViewingKeyLoadAllocation()
            let buf = UnsafeMutablePointer<ShieldedViewingKeyRestoreFFI>.allocate(
                capacity: rows.count
            )
            allocation.entries = buf
            allocation.entriesCount = rows.count
            var written = 0
            for row in rows {
                var entry = ShieldedViewingKeyRestoreFFI()
                Swift.withUnsafeMutableBytes(of: &entry.wallet_id) { dst in
                    row.walletId.withUnsafeBytes { dst.copyMemory(from: $0) }
                }
                entry.account_index = row.accountIndex
                Swift.withUnsafeMutableBytes(of: &entry.fvk_bytes) { dst in
                    row.fvkBytes.withUnsafeBytes { dst.copyMemory(from: $0) }
                }
                buf[written] = entry
                written += 1
                allocation.entriesInitialized = written
            }
            let entriesPtr = UnsafePointer(buf)
            shieldedViewingKeyLoadAllocations[UnsafeRawPointer(entriesPtr)] = allocation
            resultEntries = entriesPtr
            resultCount = written
        }
        return (resultEntries, resultCount, resultErrored)
    }

    func loadShieldedViewingKeysFree(entries: UnsafeRawPointer?) {
        onQueue {
            guard let entries = entries,
                  let allocation = shieldedViewingKeyLoadAllocations.removeValue(forKey: entries)
            else {
                return
            }
            allocation.release()
        }
    }

    /// Outstanding shielded-load allocations keyed by the entries
    /// pointer we handed Rust. Drained by `loadShieldedNotesFree`.
    private var shieldedLoadAllocations: [UnsafeRawPointer: ShieldedLoadAllocation] = [:]
    private var shieldedOutgoingNoteLoadAllocations:
        [UnsafeRawPointer: ShieldedOutgoingNoteLoadAllocation] = [:]
    private var shieldedSyncStateLoadAllocations:
        [UnsafeRawPointer: ShieldedSyncStateLoadAllocation] = [:]
    private var shieldedActivityLoadAllocations:
        [UnsafeRawPointer: ShieldedActivityLoadAllocation] = [:]
    private var shieldedViewingKeyLoadAllocations:
        [UnsafeRawPointer: ShieldedViewingKeyLoadAllocation] = [:]

    /// Set network, group id + birth height on the `PersistentWallet`
    /// row. Fires once at wallet registration with values the Rust side
    /// can contribute but Swift can't easily recompute (network is on
    /// the manager's SDK; the group id is the network-independent digest
    /// Rust derives from the root key; birth height is SPV's confirmed
    /// tip at creation). `walletGroupId` ties this row to its
    /// sibling-network rows for the same seed; it is left empty only if
    /// Rust handed back no bytes.
    func persistWalletMetadata(
        walletId: Data,
        network: Network,
        walletGroupId: Data,
        birthHeight: UInt32
    ) throws {
        try onQueue {
            let wallet = try ensureWalletRecord(walletId: walletId)
            wallet.network = network
            if !walletGroupId.isEmpty {
                wallet.walletGroupId = walletGroupId
            }
            wallet.birthHeight = birthHeight
            wallet.lastUpdated = Date()
            saveBackgroundContextIfNeeded(operation: "wallet_metadata", walletId: walletId)
        }
    }

    /// Set the user-facing name on the `PersistentWallet` row.
    /// Called from `PlatformWalletManager.createWallet` after the FFI
    /// returns a wallet id; only Swift knows the name, so it doesn't
    /// travel through a Rust-side callback. Silently skips if the row
    /// is missing (wallet wasn't successfully registered).
    public func setWalletName(walletId: Data, name: String) {
        onQueue {
            guard let wallet = findWalletRecord(walletId: walletId) else { return }
            wallet.name = name
            wallet.lastUpdated = Date()
            saveBackgroundContextIfNeeded(operation: "wallet_name", walletId: walletId)
        }
    }

    /// Load the persisted seed-binding marker for `walletId`, or `nil`
    /// if none was ever written (first launch, pre-column row). The
    /// marker is opaque to Swift — it round-trips into
    /// `platform_wallet_verify_seed_binds_to_wallet_cached`, where Rust
    /// decides whether it still proves the binding.
    public func seedBindingMarker(walletId: Data) -> String? {
        onQueue {
            findWalletRecord(walletId: walletId)?.seedBindingVerifiedMarker
        }
    }

    /// Persist the seed-binding marker the cached verify FFI handed
    /// back (it returns one only when a full verification ran and
    /// bound). Silently skips if the row is missing, mirroring
    /// `setWalletName`.
    public func setSeedBindingMarker(walletId: Data, marker: String) {
        onQueue {
            guard let wallet = findWalletRecord(walletId: walletId) else { return }
            wallet.seedBindingVerifiedMarker = marker
            wallet.lastUpdated = Date()
            saveBackgroundContextIfNeeded(operation: "seed_binding_marker", walletId: walletId)
        }
    }

    /// Count `PersistentWallet` rows for `walletId` across ALL
    /// networks (deliberately ignores `self.network`). The mnemonic /
    /// metadata in the Keychain are shared by every network's row, so
    /// `deleteWallet` consults this after wiping its own network's row
    /// to decide whether the shared Keychain material can be purged.
    public func walletRowCountAcrossNetworks(walletId: Data) throws -> Int {
        try onQueue {
            let descriptor = FetchDescriptor<PersistentWallet>(
                predicate: PersistentWallet.predicate(walletId: walletId)
            )
            return try backgroundContext.fetchCount(descriptor)
        }
    }

    /// What the store holds for one wallet id, on any network.
    enum StoredWalletNetwork: Equatable {
        /// No `PersistentWallet` row for the id.
        case noRow
        /// A row whose `networkRaw` is not recorded.
        case unrecorded
        /// A row of this `Network.rawValue`.
        case recorded(UInt32)
    }

    /// The `PersistentWallet` row for `walletId` and its network, on any
    /// network (deliberately ignores `self.network`). `deleteWallet` reads it
    /// to refuse a wallet it cannot show is its own network's.
    func storedWalletNetwork(walletId: Data) throws -> StoredWalletNetwork {
        try onQueue {
            let descriptor = FetchDescriptor<PersistentWallet>(
                predicate: PersistentWallet.predicate(walletId: walletId)
            )
            guard let row = try backgroundContext.fetch(descriptor).first else { return .noRow }
            return row.networkRaw.map(StoredWalletNetwork.recorded) ?? .unrecorded
        }
    }

    public func identityIdsForWallet(walletId: Data) throws -> [Data] {
        try onQueue {
            let descriptor = FetchDescriptor<PersistentWallet>(
                predicate: walletRecordPredicate(walletId: walletId)
            )
            guard let walletRow = try backgroundContext.fetch(descriptor).first else {
                return []
            }
            return walletRow.identities.map { $0.identityId }
        }
    }

    /// Discard completed legacy-migration snapshots for this store before an
    /// explicit wallet deletion, even when there are no live wallet rows left.
    /// Full snapshots can contain multiple wallets; their removal leaves all
    /// current live rows intact. Pending recovery and cleanup errors are fatal.
    /// Call before removing associated keys so failures remain retryable.
    public func deleteCompletedMigrationSnapshots() throws {
        try onQueue { try deleteCompletedMigrationSnapshotsOnQueue() }
    }

    private func deleteCompletedMigrationSnapshotsOnQueue() throws {
        let urls = Set(modelContainer.configurations
            .filter { !$0.isStoredInMemoryOnly }.map(\.url))
        for url in urls.sorted(by: { $0.path < $1.path }) {
            try DashLegacySchemaBridge.deleteCompletedSnapshots(at: url)
        }
    }

    /// Wipe a wallet's SwiftData footprint, including completed store snapshots.
    public func deleteWalletData(walletId: Data) throws {
        SDKLogger.event(
            "persistence_wallet_delete_started",
            category: .persistence,
            fields: ["wallet_reference": .reference(walletId)]
        )
        try onQueue {
            do {
                // Run before the first saved deletion, including retries where
                // the wallet row is already absent. Stay on the handler queue.
                try deleteCompletedMigrationSnapshotsOnQueue()
                let walletDescriptor = FetchDescriptor<PersistentWallet>(
                    predicate: walletRecordPredicate(walletId: walletId)
                )
                let walletRow = try backgroundContext.fetch(walletDescriptor).first
                let walletNetwork = walletRow?.network
                // Sidecars retain an explicit network key. Preserve other-network
                // rows even when retrying after this handler's wallet row is gone.
                let metadataNetwork = self.network ?? walletNetwork
                let metadata: FetchDescriptor<PersistentIdentityBalanceMetadata>
                if let raw = metadataNetwork?.rawValue {
                    metadata = FetchDescriptor(predicate: #Predicate {
                        $0.walletId == walletId && $0.networkRaw == raw
                    })
                } else {
                    metadata = FetchDescriptor(predicate: #Predicate { $0.walletId == walletId })
                }
                // Without a network, only unclaimed sidecars are safe to purge.
                // Do not infer ownership from an unrelated handler's network.
                var claimedNetworks = Set<UInt32>()
                if metadataNetwork == nil {
                    let owners = FetchDescriptor<PersistentWallet>(
                        predicate: #Predicate { $0.walletId == walletId })
                    claimedNetworks = Set(try backgroundContext.fetch(owners).compactMap(\.networkRaw))
                }
                for row in try backgroundContext.fetch(metadata)
                    where !claimedNetworks.contains(row.networkRaw) {
                    backgroundContext.delete(row)
                }
                // The private contact request scan state carries the same
                // explicit network key, so it is purged by the same rule,
                // except a position record whose unresolved-payment marker
                // is set: it stands for a private payment that may still
                // execute, so it outlives the wallet until a record stored
                // cleared for the same wallet and identity replaces it, and
                // the next load hands it back as retained
                // (`loadPrivateContactScanStateWalletIds`).
                let positions: FetchDescriptor<PersistentPrivateContactRequestsPosition>
                let addresses: FetchDescriptor<PersistentPrivateShieldedAddress>
                if let raw = metadataNetwork?.rawValue {
                    positions = FetchDescriptor(predicate: #Predicate {
                        $0.walletId == walletId && $0.networkRaw == raw
                    })
                    addresses = FetchDescriptor(predicate: #Predicate {
                        $0.walletId == walletId && $0.networkRaw == raw
                    })
                } else {
                    positions = FetchDescriptor(predicate: #Predicate { $0.walletId == walletId })
                    addresses = FetchDescriptor(predicate: #Predicate { $0.walletId == walletId })
                }
                for row in try backgroundContext.fetch(positions)
                    where !claimedNetworks.contains(row.networkRaw) && !row.privatePaymentsUnresolved {
                    backgroundContext.delete(row)
                }
                for row in try backgroundContext.fetch(addresses)
                    where !claimedNetworks.contains(row.networkRaw) {
                    backgroundContext.delete(row)
                }
                // Outpoint locks carry the same explicit network key.
                let locks: FetchDescriptor<PersistentLockedOutpoint>
                if let raw = metadataNetwork?.rawValue {
                    locks = FetchDescriptor(predicate: #Predicate {
                        $0.walletId == walletId && $0.networkRaw == raw
                    })
                } else {
                    locks = FetchDescriptor(predicate: #Predicate { $0.walletId == walletId })
                }
                for row in try backgroundContext.fetch(locks)
                    where !claimedNetworks.contains(row.networkRaw) {
                    backgroundContext.delete(row)
                }
                // So do the transactions stored before they are sent. They are
                // deleted in PHASE 3, in one save with the accounts: a wallet
                // that a stopped wipe lets restore must not have forgotten a
                // payment the network may have.
                let pendingBroadcasts: FetchDescriptor<PersistentPendingBroadcast>
                if let raw = metadataNetwork?.rawValue {
                    pendingBroadcasts = FetchDescriptor(predicate: #Predicate {
                        $0.walletId == walletId && $0.networkRaw == raw
                    })
                } else {
                    pendingBroadcasts = FetchDescriptor(predicate: #Predicate { $0.walletId == walletId })
                }
                let pendingBroadcastRows = try modelFetcher.fetch(pendingBroadcasts, in: backgroundContext)
                    .filter { !claimedNetworks.contains($0.networkRaw) }
                // So do the wallet's own post-quantum Platform addresses,
                // which go whether or not this handler stores new ones. They
                // are deleted in PHASE 3, in one save with the accounts: until
                // the accounts are gone a wipe that stopped halfway restores
                // the wallet, and without these rows it would come back not
                // watching addresses it has no seed to derive again.
                let p2pqkhAddresses: FetchDescriptor<PersistentPlatformP2pqkhAddress>
                if let raw = metadataNetwork?.rawValue {
                    p2pqkhAddresses = FetchDescriptor(predicate: #Predicate {
                        $0.walletId == walletId && $0.networkRaw == raw
                    })
                } else {
                    p2pqkhAddresses = FetchDescriptor(predicate: #Predicate { $0.walletId == walletId })
                }
                let p2pqkhAddressRows = try backgroundContext.fetch(p2pqkhAddresses)
                    .filter { !claimedNetworks.contains($0.networkRaw) }

                // Pending operations carry the same explicit network key.
                // Rust removes them when it removes the wallet; this covers
                // a wallet deleted while no manager has it loaded.
                let pendingOperations: FetchDescriptor<PersistentPendingOperation>
                if let raw = metadataNetwork?.rawValue {
                    pendingOperations = FetchDescriptor(predicate: #Predicate {
                        $0.walletId == walletId && $0.networkRaw == raw
                    })
                } else {
                    pendingOperations = FetchDescriptor(predicate: #Predicate { $0.walletId == walletId })
                }
                for row in try backgroundContext.fetch(pendingOperations)
                    where !claimedNetworks.contains(row.networkRaw) {
                    backgroundContext.delete(row)
                }
                if let walletRow = walletRow {
                    // Wallet → identities is `.nullify`; this delete
                    // path cascades them explicitly.
                    let identitiesToDelete = Array(walletRow.identities)
                    let identityIds = identitiesToDelete.map { $0.identityId }

                    for identityId in identityIds {
                        let balanceDescriptor = FetchDescriptor<PersistentTokenBalance>(
                            predicate: PersistentTokenBalance.predicate(identityId: identityId)
                        )
                        for row in try backgroundContext.fetch(balanceDescriptor) {
                            backgroundContext.delete(row)
                        }
                    }

                    // SwiftData fatals during save() whenever it has
                    // to null out a non-optional inverse on a child
                    // being processed in the same save batch (the
                    // canonical wording is
                    //   `Cannot remove PersistentX from relationship
                    //    Y on PersistentZ because an appropriate
                    //    default value is not configured`).
                    // Marking children for delete in the SAME batch
                    // doesn't help — SwiftData still walks their
                    // inverses during the merge phase.
                    //
                    // The workaround is to delete each layer in its
                    // own `save()`, parent last, so by the time the
                    // parent's delete runs its relationship
                    // collections are empty and SwiftData has no
                    // inverse to clean up. Costs us atomicity (four
                    // saves) — acceptable for a user-initiated wipe.
                    //
                    // PHASE 1: delete every identity's cascade-children
                    // whose inverse to identity is non-optional (DPNS
                    // names, DashPay profile, DashPay contact profiles,
                    // DashPay contact requests, DashPay payments, DashPay
                    // ignored senders). PublicKey, Document, and
                    // TokenBalance inverses to identity are already
                    // Optional and don't need pre-deletion.
                    //
                    // Every one of these rows has a non-optional
                    // `owner: PersistentIdentity`, so omitting any of them
                    // makes PHASE 2's identity delete hit the SwiftData
                    // fatal PHASE 1 exists to avoid — aborting the wipe and
                    // leaving sender-controlled DashPay strings (contact
                    // profile display name / public message / avatar URL),
                    // plaintext counterparty/memo/amount/txid (payments),
                    // and privacy-relevant ignored-sender ids on disk after
                    // a user-initiated wallet wipe.
                    for identity in identitiesToDelete {
                        identity.deleteChildrenWithRequiredInverse(in: backgroundContext)
                    }
                    try backgroundContext.save()

                    // PHASE 2: delete the identities themselves now
                    // that their problematic cascade children are
                    // gone from the store.
                    for identity in identitiesToDelete {
                        try PersistentDashpayPaymentAddresses.removeOwned(in: backgroundContext,
                            networkRaw: identity.networkRaw, ownerIdentityId: identity.identityId)
                        backgroundContext.delete(identity)
                    }
                    try backgroundContext.save()

                    // PHASE 3: delete the wallet's accounts. Same
                    // reasoning — `PersistentAccount.wallet` is
                    // non-optional; deleting accounts in their own
                    // save() pass leaves the wallet's `accounts`
                    // collection empty when the wallet itself is
                    // deleted.
                    let accountsToDelete = Array(walletRow.accounts)
                    for account in accountsToDelete {
                        backgroundContext.delete(account)
                    }
                    // Keep accounting until the accounts are removed. If an
                    // earlier save fails, the wallet can reload with its
                    // backfill marker set and still needs these rows.
                    let accountingRows = FetchDescriptor<PersistentTransactionAccounting>(
                        predicate: #Predicate { $0.walletId == walletId })
                    for row in try backgroundContext.fetch(accountingRows) {
                        backgroundContext.delete(row)
                    }
                    for row in p2pqkhAddressRows {
                        backgroundContext.delete(row)
                    }
                    for row in pendingBroadcastRows {
                        backgroundContext.delete(row)
                    }
                    try backgroundContext.save()
                } else {
                    // Left by a wipe whose wallet row is already gone.
                    for row in p2pqkhAddressRows {
                        backgroundContext.delete(row)
                    }
                    for row in pendingBroadcastRows {
                        backgroundContext.delete(row)
                    }
                }

                // The txo / pending-input / asset-lock tables are keyed
                // by raw `walletId` with no relationship to
                // `PersistentWallet`, so the wallet-row delete below
                // does not cascade them — purge them explicitly.
                // `walletId` is network-scoped (key-wallet folds a
                // domain tag + network discriminant into the digest),
                // so every row under this id belongs to this wallet on
                // this network alone and the purge can't touch a
                // sibling network's cached state; a mnemonic's rows on
                // other networks live under different walletIds, tied
                // together only by `walletGroupId`.
                let txoDescriptor = FetchDescriptor<PersistentTxo>(
                    predicate: #Predicate<PersistentTxo> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(txoDescriptor) {
                    backgroundContext.delete(row)
                }

                let pendingDescriptor = FetchDescriptor<PersistentPendingInput>(
                    predicate: #Predicate<PersistentPendingInput> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(pendingDescriptor) {
                    backgroundContext.delete(row)
                }

                // `loadCachedAssetLocksOnQueue` rehydrates these rows on
                // the wallet-load path back into the Rust-side
                // `unused_asset_locks` map so an in-flight registration
                // can resume across an app kill. Without this cleanup,
                // delete-then-reimport of the same wallet would
                // resurrect stale Pending / Resumable asset-lock state
                // that the user thought they had wiped.
                let assetLockDescriptor = FetchDescriptor<PersistentAssetLock>(
                    predicate: #Predicate<PersistentAssetLock> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(assetLockDescriptor) {
                    backgroundContext.delete(row)
                }

                // Shielded (Orchard) per-wallet state. These four
                // tables are keyed by raw `walletId` (no relationship
                // to `PersistentWallet`), so the wallet-row delete
                // below does not cascade them — purge them explicitly
                // or they leak after a wipe and could resurface /
                // mis-attribute if the same `walletId` is reimported
                // (activity rows rehydrate into Rust via the
                // `on_load_shielded_activity_fn` callback as ghost
                // history and suppress fresh scan-derived entries).
                let shieldedNoteDescriptor = FetchDescriptor<PersistentShieldedNote>(
                    predicate: #Predicate<PersistentShieldedNote> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(shieldedNoteDescriptor) {
                    backgroundContext.delete(row)
                }

                let shieldedOutgoingNoteDescriptor = FetchDescriptor<PersistentShieldedOutgoingNote>(
                    predicate: #Predicate<PersistentShieldedOutgoingNote> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(shieldedOutgoingNoteDescriptor) {
                    backgroundContext.delete(row)
                }

                let shieldedSyncStateDescriptor = FetchDescriptor<PersistentShieldedSyncState>(
                    predicate: #Predicate<PersistentShieldedSyncState> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(shieldedSyncStateDescriptor) {
                    backgroundContext.delete(row)
                }

                let shieldedActivityDescriptor = FetchDescriptor<PersistentShieldedActivity>(
                    predicate: #Predicate<PersistentShieldedActivity> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(shieldedActivityDescriptor) {
                    backgroundContext.delete(row)
                }

                let shieldedViewingKeyDescriptor = FetchDescriptor<PersistentShieldedViewingKey>(
                    predicate: #Predicate<PersistentShieldedViewingKey> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(shieldedViewingKeyDescriptor) {
                    backgroundContext.delete(row)
                }

                // Masternode aggregation rows, keyed by raw `walletId` (no
                // relationship to `PersistentWallet`), so the wallet-row
                // delete below does not cascade them. `MasternodeSync` never
                // prunes on an empty aggregation (its no-prune-on-empty
                // rule), so without an explicit purge a delete-then-reimport
                // of the same wallet resurrects stale masternode rows
                // indefinitely.
                let masternodeDescriptor = FetchDescriptor<PersistentMasternode>(
                    predicate: #Predicate<PersistentMasternode> { $0.walletId == walletId }
                )
                for row in try backgroundContext.fetch(masternodeDescriptor) {
                    backgroundContext.delete(row)
                }

                if let walletRow = walletRow {
                    backgroundContext.delete(walletRow)
                }

                try backgroundContext.save()

                // Orphan sweep: drop tx rows no longer referenced by any
                // wallet. A row is referenced through the TXO graph
                // (outputs / inputs / pendingInputs) OR through the
                // `involvedAccounts` join — payload-only special txs
                // (e.g. a ProRegTx matching a provider owner key) have
                // no TXOs anywhere yet legitimately belong to a live
                // account, so sweeping on the TXO relations alone would
                // erase another wallet's payload-only history. The
                // deleted wallet's own payload-only rows still qualify:
                // its accounts were deleted (and their join links
                // nullified) in the earlier save above.
                let txRows = try backgroundContext.fetch(FetchDescriptor<PersistentTransaction>())
                for tx in txRows where tx.outputs.isEmpty &&
                    tx.inputs.isEmpty &&
                    tx.pendingInputs.isEmpty &&
                    tx.involvedAccounts.isEmpty {
                    backgroundContext.delete(tx)
                }

                let syncKeys = [walletId] + (walletNetwork.map { [legacySyncStateKey(for: $0)] } ?? [])
                for key in syncKeys {
                    let syncDescriptor = FetchDescriptor<PersistentPlatformAddressesSyncState>(
                        predicate: #Predicate { $0.walletId == key }
                    )
                    for syncRow in try backgroundContext.fetch(syncDescriptor) {
                        backgroundContext.delete(syncRow)
                    }
                }

                try backgroundContext.save()
                SDKLogger.event(
                    "persistence_wallet_delete_completed",
                    category: .persistence,
                    fields: ["wallet_reference": .reference(walletId)]
                )
            } catch {
                backgroundContext.rollback()
                SDKLogger.event(
                    "persistence_wallet_delete_failed",
                    category: .persistence,
                    severity: .error,
                    fields: ["wallet_reference": .reference(walletId)],
                    error: error
                )
                throw error
            }
        }
    }

    // MARK: - Watch-only Restore: Account xpub

    /// Upsert a `PersistentAccount` row with the full `AccountSpecFFI`
    /// payload. Key is `(walletId, type_tag, index, registration_index,
    /// key_class, user_identity_id, friend_identity_id)` — everything
    /// that uniquely identifies an account across variants.
    func persistAccount(walletId: Data, spec: AccountSpecFFI) throws {
        try onQueue {
            guard let wallet = try fetchWalletRecord(walletId: walletId) else { return }
            let typeTag = UInt32(spec.type_tag)
            let index = spec.index
            let registrationIndex = spec.registration_index
            let keyClass = spec.key_class
            var userIdentityId = Data(count: 32)
            withUnsafeBytes(of: spec.user_identity_id) { src in
                userIdentityId.withUnsafeMutableBytes { dst in
                    dst.copyMemory(from: src)
                }
            }
            var friendIdentityId = Data(count: 32)
            withUnsafeBytes(of: spec.friend_identity_id) { src in
                friendIdentityId.withUnsafeMutableBytes { dst in
                    dst.copyMemory(from: src)
                }
            }
            let xpubBytes: Data
            if let xpubPtr = spec.account_xpub_bytes, spec.account_xpub_bytes_len > 0 {
                xpubBytes = Data(bytes: xpubPtr, count: Int(spec.account_xpub_bytes_len))
            } else {
                xpubBytes = Data()
            }

            // Upsert keyed by the full account identity. We can't easily
            // express the identity tuple in a #Predicate with local `Data`
            // captures, so fetch by (walletId, accountType, accountIndex)
            // and verify the richer fields in Swift.
            let descriptor = FetchDescriptor<PersistentAccount>(
                predicate: #Predicate {
                    $0.wallet.walletId == walletId
                        && $0.accountType == typeTag
                        && $0.accountIndex == index
                }
            )
            let existing = try modelFetcher.fetch(descriptor, in: backgroundContext)
            let match = existing.first { acc in
                // `standardTag` splits Standard accounts into BIP44 (0)
                // and BIP32 (1) variants. Without it, the second emit
                // (whichever the Rust side serializes last) silently
                // aliases onto the first row and the BIP32 account is
                // never persisted as its own record.
                acc.standardTag == spec.standard_tag
                    && acc.registrationIndex == registrationIndex
                    && acc.keyClass == keyClass
                    && acc.userIdentityId == userIdentityId
                    && acc.friendIdentityId == friendIdentityId
            }
            let account: PersistentAccount
            if let match = match {
                account = match
            } else {
                account = PersistentAccount(
                    wallet: wallet,
                    accountType: typeTag,
                    accountIndex: index,
                    accountTypeName: accountTypeName(
                        for: spec.type_tag,
                        standardTag: spec.standard_tag
                    )
                )
                backgroundContext.insert(account)
            }
            account.standardTag = spec.standard_tag
            account.registrationIndex = registrationIndex
            account.keyClass = keyClass
            account.userIdentityId = userIdentityId
            account.friendIdentityId = friendIdentityId
            account.accountExtendedPubKeyBytes = xpubBytes
            account.lastUpdated = Date()
            saveBackgroundContextIfNeeded(operation: "account_registration", walletId: walletId)
        }
    }

    // MARK: - Watch-only Restore: Load

    /// Enumerate persisted wallets into heap-allocated `WalletRestoreEntryFFI[]`.
    ///
    /// Ownership: Swift owns every allocation returned and retains them
    /// on `self.loadAllocations` keyed by the entries pointer. Rust
    /// calls `loadWalletListFree` exactly once after it's done reading,
    /// at which point we release the allocations.
    ///
    /// A wallet is "restorable" when it has at least one
    /// `PersistentAccount` row with non-empty
    /// `accountExtendedPubKeyBytes`. The Rust side reconstructs the
    /// external-signable `Wallet` via `Wallet::new_external_signable(network,
    /// wallet_id, accounts)`; accounts come directly from the spec
    /// array, wallet id from the top-level struct.
    ///
    /// One-shot upgrade heal: promote `isLocal` on wallet-linked rows
    /// still carrying `false` — the persister used to write a
    /// constant `false`, so a wallet's own identities (which are
    /// always local) were mis-marked on stores from that era.
    /// Promote-only and idempotent; a `true` on an unlinked row
    /// (manual add) is never touched. Runs here because load is the
    /// one guaranteed per-launch pass over the store, outside any
    /// changeset round.
    private func healIdentityIsLocalFlags() {
        guard !inChangeset else { return }
        guard let rows = try? backgroundContext.fetch(
            FetchDescriptor<PersistentIdentity>()
        ) else { return }
        var healed = 0
        for row in rows where row.wallet != nil && !row.isLocal {
            row.isLocal = true
            healed += 1
        }
        guard healed > 0 else { return }
        do {
            try backgroundContext.save()
            SDKLogger.event(
                "persistence_identity_flags_healed",
                category: .persistence,
                fields: ["row_count": .integer(Int64(healed))]
            )
        } catch {
            // Non-fatal: the next launch retries. Roll back so the
            // failed heal can't bleed into the restore fetches below.
            backgroundContext.rollback()
            SDKLogger.event(
                "persistence_identity_flags_heal_failed",
                category: .persistence,
                severity: .error,
                fields: ["row_count": .integer(Int64(healed))],
                error: error
            )
        }
    }

    /// Wire-order funding txids of every persisted asset lock whose
    /// status is `InstantSendLocked` or beyond — the locks whose
    /// funding TXOs are provably gone.
    ///
    /// Not scoped to a wallet: InstantSend / chain finality is a
    /// property of the spending transaction, and that transaction can
    /// consume inputs tracked by more than one wallet. Scoping would
    /// leave a sibling wallet's input of the same lock stale.
    ///
    /// Throws rather than returning an empty set on a fetch failure. An
    /// empty set is a positive claim — "no lock has finalized" — and the
    /// caller acts on it by restoring every `isSpent == false` row,
    /// exactly the phantom UTXOs this guard exists to withhold. A read
    /// fault must reject the snapshot instead.
    private func finalizedAssetLockFundingTxids() throws -> Set<Data> {
        let finalized = Self.assetLockStatusInstantSendLocked
        let descriptor = FetchDescriptor<PersistentAssetLock>(
            predicate: #Predicate { $0.statusRaw >= finalized }
        )
        let rows = try modelFetcher.fetch(descriptor, in: backgroundContext)
        var txids = Set<Data>()
        txids.reserveCapacity(rows.count)
        for row in rows {
            guard let txid = Self.assetLockFundingTxid(outPointHex: row.outPointHex) else {
                continue
            }
            txids.insert(txid)
        }
        return txids
    }

    /// Whether the wire-order `txid` funds a persisted asset lock whose
    /// status is `InstantSendLocked` or beyond. The single-txid form of
    /// `finalizedAssetLockFundingTxids()`: same status threshold, same
    /// wallet-agnostic scope, and the match is confirmed through the same
    /// `assetLockFundingTxid` decoder. The prefix only narrows the fetch;
    /// it relies on `PersistentAssetLock.encodeOutPoint`, the sole writer
    /// of `outPointHex`, emitting lowercase display-order hex.
    ///
    /// Throws on a fetch failure; the caller decides how to fail closed.
    private func fundsFinalizedAssetLock(txid: Data) throws -> Bool {
        let finalized = Self.assetLockStatusInstantSendLocked
        let prefix = txid.reversed().map { String(format: "%02x", $0) }.joined() + ":"
        let descriptor = FetchDescriptor<PersistentAssetLock>(
            predicate: #Predicate {
                $0.statusRaw >= finalized && $0.outPointHex.starts(with: prefix)
            }
        )
        return try modelFetcher.fetch(descriptor, in: backgroundContext).contains {
            Self.assetLockFundingTxid(outPointHex: $0.outPointHex) == txid
        }
    }

    /// Returns `(nil, 0)` if nothing is restorable.
    func loadWalletList() -> (entries: UnsafePointer<WalletRestoreEntryFFI>?, count: Int, errored: Bool) {
        SDKLogger.event(
            "persistence_wallet_load_started",
            category: .persistence,
            fields: [
                "network": .publicText(network.map { String(describing: $0) } ?? "all")
            ]
        )
        return onQueue {
        healIdentityIsLocalFlags()
        // Scope the fetch to the handler's bound network so a
        // per-network manager only sees its own wallets. If
        // `network` is `nil` (legacy callers that haven't threaded
        // network through yet) we fall back to the cross-network
        // fetch — those callers were already fragile against
        // cross-network data and the new path keeps them on the
        // pre-refactor behavior until they migrate.
        let walletDescriptor: FetchDescriptor<PersistentWallet>
        if let network = self.network {
            let raw = network.rawValue
            walletDescriptor = FetchDescriptor<PersistentWallet>(
                predicate: #Predicate { $0.networkRaw == raw }
            )
        } else {
            walletDescriptor = FetchDescriptor<PersistentWallet>()
        }
        let wallets: [PersistentWallet]
        do {
            wallets = try modelFetcher.fetch(walletDescriptor, in: backgroundContext)
        } catch {
            // Surfacing the SwiftData failure to Rust is critical —
            // returning success-with-empty here would let restore
            // appear to "succeed" with zero wallets, hiding a real
            // database fault from the user. The callback returns
            // non-zero on `errored == true`.
            SDKLogger.event(
                "persistence_wallet_load_failed",
                category: .persistence,
                severity: .error,
                fields: ["phase": .publicText("wallet_fetch")],
                error: error
            )
            return (nil, 0, true)
        }
        let restorable = wallets.filter { wallet in
            wallet.accounts.contains { ($0.accountExtendedPubKeyBytes?.isEmpty == false) }
        }
        if restorable.isEmpty {
            SDKLogger.event(
                "persistence_wallet_load_completed",
                category: .persistence,
                fields: ["wallet_count": .integer(0)]
            )
            return (nil, 0, false)
        }

        // Single bucketed fetch of every unspent `PersistentTxo` so
        // each wallet's per-iteration buffer build is a dictionary
        // lookup instead of a fresh database round-trip. Prefetches
        // `account.wallet` to keep the legacy-walletId routing path
        // (rows whose `walletId` field defaults to `Data()` because
        // they predate the denorm) from triggering one SwiftData
        // fault per row when we resolve the parent wallet.
        //
        // The fetch happens BEFORE we allocate `entriesPtr` /
        // `LoadAllocation` so an early fetch failure doesn't leak
        // the entries buffer (`LoadAllocation.release` is only
        // called on the path through `loadAllocations` after the
        // pointer hand-off to Rust succeeds).
        var unspentBuckets: [Data: [PersistentTxo]] = [:]
        do {
            var unspentDescriptor = FetchDescriptor<PersistentTxo>(
                predicate: #Predicate { $0.isSpent == false }
            )
            unspentDescriptor.relationshipKeyPathsForPrefetching = [
                \.account,
                // Read once per row by the asset-lock spend guard below.
                \.spendingTransaction,
                // Read once per row for the txid and the creating
                // transaction's context in `buildUtxoRestoreBuffer`.
                \.transaction,
            ]
            // Bail with `errored = true` on a SwiftData failure rather
            // than degrading to an empty bucket map. Without this, Rust
            // would see `entry.utxos_count == 0` for every wallet,
            // skip `wallet_info.update_balance()`, and the restore
            // would silently report zero core-chain funds — exactly
            // the failure mode this code path was added to eliminate.
            let unspent: [PersistentTxo]
            do {
                unspent = try modelFetcher.fetch(unspentDescriptor, in: backgroundContext)
            } catch {
                SDKLogger.event(
                    "persistence_wallet_load_failed",
                    category: .persistence,
                    severity: .error,
                    fields: ["phase": .publicText("unspent_txo_fetch")],
                    error: error
                )
                return (nil, 0, true)
            }
            // Finalized-asset-lock guard, and the one-shot heal for
            // rows a missed callback left behind (mirror of Kotlin
            // `buildUtxoRestoreData`). An asset-lock tx burns its value
            // into the special-tx payload and often has no wallet-owned
            // standard output, so SPV block matching can miss it: the
            // spender's transaction row never leaves mempool context and
            // the in-block flip in `resolveInputOutpoint` never runs,
            // leaving its funding TXOs at `isSpent == false` — which this
            // fetch hands straight back to Rust as spendable, on every
            // launch. The lock's own status is the finality signal that
            // did arrive; from `InstantSendLocked` on, the output is gone.
            //
            // The callback-time reconcile in `persistAssetLocks` cannot
            // cover these: `Consumed` is terminal and never re-upserts, so
            // a wallet whose lock finalized before that reconcile existed
            // has no future callback to repair it. Load is the one
            // guaranteed per-launch pass, so it repairs them here.
            //
            // Exclusion does not depend on the repair being durable: rows
            // are dropped from the restore set first, and the heal is
            // saved opportunistically afterwards.
            let finalizedLockTxids: Set<Data>
            do {
                finalizedLockTxids = try finalizedAssetLockFundingTxids()
            } catch {
                // Same contract as the unspent fetch above: bail with
                // `errored = true` rather than degrade. Treating an
                // unreadable lock table as "no lock has finalized"
                // rehydrates the phantom inputs the guard exists to
                // withhold — the exact inverse of its safety claim.
                NSLog(
                    "[persistor-load:swift] PersistentAssetLock finalized fetch failed: %@",
                    String(describing: error)
                )
                return (nil, 0, true)
            }
            var liveUnspent: [PersistentTxo] = []
            liveUnspent.reserveCapacity(unspent.count)
            var healed = 0
            for row in unspent {
                if let spender = row.spendingTransaction {
                    if finalizedLockTxids.contains(spender.txid) {
                        row.isSpent = true
                        row.lastUpdated = Date()
                        healed += 1
                        continue
                    }
                    // Mined, and settled for the coin's wallet by something
                    // that came after the spend was linked: a lock, or a part
                    // the wallet got in it.
                    if blockSpends(row, spender: spender) { continue }
                }
                liveUnspent.append(row)
            }
            // Skip the write mid-round: saving inside a changeset
            // bracket would commit the round's staged writes early.
            // The exclusion above already holds for this launch.
            if healed > 0 && !self.inChangeset {
                do {
                    try backgroundContext.save()
                    NSLog(
                        "[persistor-load:swift] healed %d asset-lock-consumed UTXO row(s)",
                        healed
                    )
                } catch {
                    // Non-fatal: the next launch retries. Roll back so
                    // the failed heal can't bleed into the restore
                    // marshalling below.
                    backgroundContext.rollback()
                    NSLog(
                        "[persistor-load:swift] asset-lock UTXO heal save failed: %@",
                        String(describing: error)
                    )
                }
            }
            unspentBuckets.reserveCapacity(restorable.count)
            for row in liveUnspent {
                guard row.account != nil else { continue }
                let key: Data
                if !row.walletId.isEmpty {
                    key = row.walletId
                } else if let account = row.account {
                    // `account.wallet` is non-optional on the
                    // model but is a fault-loaded relationship;
                    // a relationship-store inconsistency would
                    // crash here, so guard via Optional cast.
                    let wallet: PersistentWallet? = account.wallet
                    guard let resolved = wallet else { continue }
                    key = resolved.walletId
                } else {
                    continue
                }
                unspentBuckets[key, default: []].append(row)
            }
        }

        let paymentAddressRows: [PersistentDashpayPaymentAddresses]
        do {
            paymentAddressRows = try modelFetcher.fetch(FetchDescriptor<PersistentDashpayPaymentAddresses>(), in: backgroundContext)
        } catch {
            SDKLogger.event("persistence_profile_addresses_load_failed", category: .persistence,
                severity: .error, error: error)
            return (nil, 0, true)
        }
        let addressesByOwner = Dictionary(grouping: paymentAddressRows, by: \.ownerIdentityId)

        let unconfirmed: [PersistentTransaction]
        do {
            unconfirmed = try unconfirmedTransactions()
        } catch {
            SDKLogger.event(
                "persistence_wallet_load_failed",
                category: .persistence,
                severity: .error,
                fields: ["phase": .publicText("unconfirmed_transaction_fetch")],
                error: error
            )
            return (nil, 0, true)
        }

        // Allocate `entriesPtr` and the `LoadAllocation` here — past
        // the fallible SwiftData fetch above — so an early-error path
        // doesn't leak the entries buffer (LoadAllocation only gets
        // released through the `loadAllocations` map after the
        // successful pointer hand-off at the bottom of this fn).
        let allocation = LoadAllocation()
        let entriesPtr = UnsafeMutablePointer<WalletRestoreEntryFFI>.allocate(
            capacity: restorable.count
        )
        allocation.entries = entriesPtr
        allocation.entriesCount = restorable.count

        for (i, w) in restorable.enumerated() {
            let sortedAccounts = w.accounts
                .filter { ($0.accountExtendedPubKeyBytes?.isEmpty == false) }
                .sorted {
                    ($0.accountType, $0.accountIndex, $0.registrationIndex, $0.keyClass)
                        < ($1.accountType, $1.accountIndex, $1.registrationIndex, $1.keyClass)
                }
            let accountsBuffer: UnsafeMutablePointer<AccountSpecFFI>?
            let accountsWritten: Int
            if sortedAccounts.isEmpty {
                accountsBuffer = nil
                accountsWritten = 0
            } else {
                let buf = UnsafeMutablePointer<AccountSpecFFI>.allocate(capacity: sortedAccounts.count)
                var written = 0
                for acc in sortedAccounts {
                    // Filter above guarantees non-nil + non-empty.
                    let xpub = acc.accountExtendedPubKeyBytes ?? Data()
                    // Reject rows whose `accountType` (UInt32) doesn't
                    // fit in `u8`. `truncatingIfNeeded` would silently
                    // wrap a corrupt 0x100+ value into a potentially-
                    // valid tag in the 0–255 range, defeating Rust's
                    // `AccountTypeTagFFI::try_from_u8` validation.
                    //
                    // A `continue` here would silently drop a
                    // funds-bearing account from the snapshot and
                    // still report a successful restore — so abort
                    // the whole load callback instead. The Rust
                    // loader treats `errored = true` as a hard fail
                    // and won't construct a half-loaded manager.
                    guard let typeTagByte = UInt8(exactly: acc.accountType) else {
                        SDKLogger.event(
                            "persistence_wallet_load_validation_failed",
                            category: .persistence,
                            severity: .error,
                            fields: [
                                "account_type": .unsignedInteger(UInt64(acc.accountType)),
                                "reason": .publicText("account_type_out_of_range"),
                                "wallet_reference": .reference(w.walletId),
                            ]
                        )
                        buf.deallocate()
                        allocation.release()
                        return (nil, 0, true)
                    }
                    let xpubBuffer = UnsafeMutablePointer<UInt8>.allocate(capacity: xpub.count)
                    xpub.copyBytes(to: xpubBuffer, count: xpub.count)
                    allocation.scalarBuffers.append((xpubBuffer, xpub.count))

                    var spec = AccountSpecFFI()
                    spec.type_tag = typeTagByte
                    spec.standard_tag = acc.standardTag
                    spec.index = acc.accountIndex
                    spec.registration_index = acc.registrationIndex
                    spec.key_class = acc.keyClass
                    copyBytes(acc.userIdentityId, into: &spec.user_identity_id)
                    copyBytes(acc.friendIdentityId, into: &spec.friend_identity_id)
                    spec.account_xpub_bytes = UnsafePointer(xpubBuffer)
                    spec.account_xpub_bytes_len = UInt(xpub.count)
                    // The platform-node (Ed25519) pool now rehydrates from
                    // this account's persisted typed core-address rows like
                    // every other pool — no dedicated batch on the spec.
                    buf[written] = spec
                    written += 1
                }
                if written == 0 {
                    buf.deallocate()
                    accountsBuffer = nil
                    accountsWritten = 0
                } else {
                    accountsBuffer = buf
                    accountsWritten = written
                    allocation.accountArrays.append((buf, written))
                }
            }

            let cachedBalances = loadCachedBalancesOnQueue(walletId: w.walletId)
            // Compact-write into the buffer with a `written` counter so
            // a malformed row (`hash.count != 20`) doesn't leave an
            // uninitialized slot in the published slice. Rust reads
            // exactly `entry.platform_address_balances_count` entries
            // from the pointer; any uninit slot would be undefined
            // behaviour. Same pattern the UTXO loader below uses.
            let addressBalancesBuffer: UnsafeMutablePointer<AddressBalanceEntryFFI>?
            let addressBalancesWritten: Int
            if cachedBalances.isEmpty {
                addressBalancesBuffer = nil
                addressBalancesWritten = 0
            } else {
                let buf = UnsafeMutablePointer<AddressBalanceEntryFFI>.allocate(
                    capacity: cachedBalances.count
                )
                var written = 0
                for cached in cachedBalances {
                    let (addressType, hash, balance, nonce, accountIndex, addressIndex, asOfHeight) =
                        cached
                    guard hash.count == 20 else { continue }

                    var hashTuple:
                        (
                            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
                        ) = (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
                    withUnsafeMutableBytes(of: &hashTuple) { raw in
                        raw.copyBytes(from: hash)
                    }

                    buf[written] = AddressBalanceEntryFFI(
                        address: PlatformAddressFFI(address_type: addressType, hash: hashTuple),
                        balance: balance,
                        nonce: nonce,
                        account_index: accountIndex,
                        address_index: addressIndex,
                        as_of_height: asOfHeight
                    )
                    written += 1
                }
                if written == 0 {
                    buf.deallocate()
                    addressBalancesBuffer = nil
                    addressBalancesWritten = 0
                } else {
                    addressBalancesBuffer = buf
                    addressBalancesWritten = written
                    allocation.addressBalanceArrays.append((buf, written))
                }
            }

            let syncState = loadCachedSyncStateOnQueue(walletId: w.walletId)

            // Identity slice. Sorted by `identityIndex` then
            // `identityId` so the rehydrated `IndexMap` order is
            // deterministic across launches; the explorer paginates by
            // index, so the order matters for stable rendering.
            let sortedIdentities = w.identities.sorted {
                if $0.identityIndex != $1.identityIndex {
                    return $0.identityIndex < $1.identityIndex
                }
                return $0.identityId.lexicographicallyPrecedes($1.identityId)
            }
            // The network Rust restores this wallet on, which also scopes
            // the identity names restored with it.
            let walletNetwork = w.network ?? .testnet
            let identitiesBuffer = buildIdentityRestoreBuffer(
                identities: sortedIdentities,
                network: walletNetwork,
                addressesByOwner: addressesByOwner,
                allocation: allocation
            )

            var entry = WalletRestoreEntryFFI()
            copyBytes(w.walletId, into: &entry.wallet_id)
            entry.network = walletNetwork.ffiValue
            entry.accounts = accountsBuffer.map { UnsafePointer($0) }
            entry.accounts_count = UInt(accountsWritten)
            entry.platform_address_balances = addressBalancesBuffer.map { UnsafePointer($0) }
            entry.platform_address_balances_count = UInt(addressBalancesWritten)
            entry.platform_sync_height = syncState?.syncHeight ?? 0
            entry.platform_sync_timestamp = syncState?.syncTimestamp ?? 0
            entry.platform_last_known_recent_block = syncState?.lastKnownRecentBlock ?? 0
            entry.identities = identitiesBuffer.map { UnsafePointer($0) }
            entry.identities_count = UInt(sortedIdentities.count)
            // Core-chain sync metadata. `PersistentWallet` doesn't
            // carry a separate `lastProcessedHeight` column today;
            // for non-pruning SPV wallets the two heights advance in
            // lockstep at runtime, so re-using `syncedHeight` keeps
            // the restored wallet aligned with the runtime invariant.
            // Sending `0` here would leave `metadata.last_processed_height`
            // at `birth_height - 1` after restore, which mis-buckets
            // matured coinbase outputs as immature in
            // `update_balance` until SPV next advances. The proper
            // fix is a dedicated column on `PersistentWallet` —
            // tracked separately.
            entry.birth_height = w.birthHeight
            entry.synced_height = w.syncedHeight
            entry.last_processed_height = w.syncedHeight
            entry.last_synced = w.lastSynced

            // Persisted `last_applied_chain_lock` bincode bytes from
            // the previous session. Rust's `build_wallet_start_state`
            // decodes these and stamps `wallet_info.metadata.
            // last_applied_chain_lock`, so the asset-lock-resume
            // CL-from-metadata fallback in `proof.rs` can fire on
            // catch-up tasks at app launch without waiting for SPV
            // to re-apply a fresh chainlock. Wallets that have
            // never observed a chainlock (fresh creations,
            // pre-feature rows) carry `nil` here and the FFI fields
            // stay null / zero — Rust load falls back to leaving
            // `metadata.last_applied_chain_lock = None`.
            if let clBytes = w.lastAppliedChainLockBytes, !clBytes.isEmpty {
                let buffer = UnsafeMutablePointer<UInt8>.allocate(
                    capacity: clBytes.count
                )
                clBytes.copyBytes(to: buffer, count: clBytes.count)
                allocation.scalarBuffers.append((buffer, clBytes.count))
                entry.last_applied_chain_lock_bytes = UnsafePointer(buffer)
                entry.last_applied_chain_lock_bytes_len = UInt(clBytes.count)
            } else {
                entry.last_applied_chain_lock_bytes = nil
                entry.last_applied_chain_lock_bytes_len = 0
            }

            // Persisted unspent UTXOs for this wallet. The SPV inbound
            // path writes `PersistentTxo` rows and flips `isSpent`
            // (rather than deleting) on spend, so the unspent set is
            // exactly `isSpent == false`. Rust routes each row into
            // the matching funds-bearing account by tag; rows whose
            // account isn't a funds variant get silently skipped on
            // the receiving side.
            let (utxoBuf, utxoCount, utxoErrored) = buildUtxoRestoreBuffer(
                rows: unspentBuckets[w.walletId] ?? [],
                allocation: allocation
            )
            // `buildUtxoRestoreBuffer` already deallocated its own
            // buffer on the errored path; release everything else
            // we've accumulated and abort the load callback so Rust
            // doesn't see a partial / dropped-row snapshot.
            if utxoErrored {
                allocation.release()
                return (nil, 0, true)
            }
            entry.utxos = utxoBuf.map { UnsafePointer($0) }
            entry.utxos_count = UInt(utxoCount)

            let (poolBuf, poolCount, poolErrored) = buildCoreAddressPoolBuffer(
                accounts: sortedAccounts,
                allocation: allocation
            )
            if poolErrored {
                allocation.release()
                return (nil, 0, true)
            }
            entry.core_address_pools = poolBuf.map { UnsafePointer($0) }
            entry.core_address_pools_count = UInt(poolCount)

            // Tracked asset-lock rows. The Rust side rehydrates these
            // into `unused_asset_locks` so an in-flight registration
            // that was killed mid-flight can resume from the latest
            // status without rebroadcasting. Empty / null when the
            // wallet has no persisted locks.
            let assetLockRows: [AssetLockEntrySnapshot]
            do {
                assetLockRows = try loadCachedAssetLocksOnQueue(walletId: w.walletId)
            } catch {
                // An unreadable operation ID must never look like "not sent".
                allocation.release()
                return (nil, 0, true)
            }
            let (assetLockBuf, assetLockCount) = buildAssetLockRestoreBuffer(
                rows: assetLockRows,
                allocation: allocation
            )
            entry.tracked_asset_locks = assetLockBuf.map { UnsafePointer($0) }
            entry.tracked_asset_locks_count = UInt(assetLockCount)

            // Funding tx records for asset locks at `statusRaw < 2`
            // (Built / Broadcast). The Rust load path re-inserts each
            // entry into the matching `standard_bip44_accounts[
            // account_index].transactions_mut()` bucket so the next
            // incoming chain-lock event can cascade-promote them.
            // Without this, the in-memory transactions map starts
            // empty after every restart, `apply_chain_lock` finds
            // nothing to promote at that height, and any asset lock
            // whose funding block has already been chain-locked
            // stays stuck at `Broadcast` indefinitely.
            //
            // Rows are filtered to `statusRaw < 2` so already-IS-
            // locked / already-chain-locked locks (which already
            // carry their proof on the `PersistentAssetLock` row and
            // don't need cascade-promotion) don't take up FFI
            // bandwidth. Empty / null when the wallet has no
            // unresolved locks.
            let (unresolvedBuf, unresolvedCount) =
                buildUnresolvedAssetLockTxRecordBuffer(
                    walletId: w.walletId,
                    allocation: allocation
                )
            entry.unresolved_asset_lock_tx_records = unresolvedBuf.map { UnsafePointer($0) }
            entry.unresolved_asset_lock_tx_records_count = UInt(unresolvedCount)

            // Sends still unconfirmed on the host. Replayed Rust-side so
            // their spend effect survives the restart; without it the
            // input comes back spendable and the balance re-counts the
            // coin — permanently, for a send that never reached the
            // network.
            do {
                try restoreUnconfirmedTransactions(
                    unconfirmed,
                    of: w.walletId,
                    unspentCoins: unspentBuckets[w.walletId] ?? [],
                    into: &entry,
                    allocation: allocation
                )
            } catch {
                SDKLogger.event(
                    "persistence_wallet_load_failed",
                    category: .persistence,
                    severity: .error,
                    fields: ["phase": .publicText("unconfirmed_input_coin_fetch")],
                    error: error
                )
                allocation.release()
                return (nil, 0, true)
            }

            // Provider special transactions (ProRegTx / ProUpServTx /
            // ProUpRegTx / ProUpRevTx) re-staged onto the provider-key
            // accounts so #876 retention keeps them and the masternode
            // list survives a restart (mirrors the asset-lock records above).
            let (providerTxBuf, providerTxCount) =
                buildProviderSpecialTxRestoreBuffer(
                    walletId: w.walletId,
                    allocation: allocation
                )
            entry.provider_special_txs = providerTxBuf.map { UnsafePointer($0) }
            entry.provider_special_txs_count = UInt(providerTxCount)

            restoreDashPayBackfill(of: w, into: &entry, allocation: allocation)

            // Primary-identity selection + gap-limit scan watermark
            // were dropped from the FFI shape — both moved off the
            // Rust manager (UI owns selection now, scan resume is
            // derived from the highest already-registered slot).
            entriesPtr[i] = entry
            // Bump the initialized-count so a later abort path's
            // `release()` only deinitializes slots that were
            // actually written (see `entriesInitialized`'s
            // doc-comment for why we can't reuse `entriesCount`).
            allocation.entriesInitialized = i + 1
        }

        let typed = UnsafePointer(entriesPtr)
        loadAllocations[UnsafeRawPointer(typed)] = allocation
        SDKLogger.event(
            "persistence_wallet_load_completed",
            category: .persistence,
            fields: ["wallet_count": .integer(Int64(restorable.count))]
        )
        return (typed, restorable.count, false)
        }  // onQueue
    }

    /// Hand the wallet's stored DashPay backfill record back on `entry`. With
    /// any of its columns `nil` the entry keeps its zero-initialised "no
    /// record". So does a cover set that is not whole entries: without a
    /// record Rust scans the contacts' range once more, while a wrong one
    /// could make it skip a scan the wallet needs.
    private func restoreDashPayBackfill(
        of wallet: PersistentWallet, into entry: inout WalletRestoreEntryFFI, allocation: LoadAllocation
    ) {
        guard let floor = wallet.dashpayBackfillFloor,
              let rewoundFrom = wallet.dashpayBackfillRewoundFrom,
              let stored = wallet.dashpayBackfillCovered else { return }
        guard let covered = DashPayBackfillCoverSet.decode(stored) else {
            SDKLogger.event(
                "persistence_dashpay_backfill_record_unreadable",
                category: .persistence,
                severity: .warning,
                fields: ["wallet_reference": .reference(wallet.walletId)]
            )
            return
        }
        entry.has_dashpay_backfill = true
        entry.dashpay_backfill_floor = floor
        entry.dashpay_backfill_rewound_from = rewoundFrom
        guard !covered.isEmpty else { return }
        let buf = UnsafeMutablePointer<DashPayBackfillCoveredContactFFI>.allocate(capacity: covered.count)
        buf.initialize(from: covered, count: covered.count)
        allocation.dashpayBackfillCoveredArrays.append((buf, covered.count))
        entry.dashpay_backfill_covered = UnsafePointer(buf)
        entry.dashpay_backfill_covered_count = UInt(covered.count)
    }

    /// Allocate a contiguous `[IdentityRestoreEntryFFI]` buffer for
    /// one wallet's identities and stash every nested allocation on
    /// `allocation` so the matching free callback can release them.
    ///
    /// Returns `nil` for an empty input — Rust treats `null` +
    /// `count == 0` as "no identities for this wallet".
    ///
    /// Every entry on a wallet's list is wallet-owned by definition
    /// (the per-identity `is_watched` flag was dropped along with the
    /// underlying `WatchedIdentity` type). The Rust side files each
    /// entry into `wallet_identities[wallet_id][identity_index]`.
    ///
    /// `dpns_names` / `contested_dpns_names` / `alias` aren't
    /// reflected here today — the sync path drops them on the floor.
    /// Both arrays come back as zero length and a `null` outer
    /// pointer. They're wired up so a future SwiftData column for
    /// either list is one-line work. The user-facing `alias` lives
    /// on `PersistentIdentity` and is read directly by the UI; it
    /// no longer roundtrips through Rust now that `ManagedIdentity`
    /// dropped its `label` field.
    /// Build a contiguous `[UtxoRestoreEntryFFI]` buffer for one
    /// wallet's unspent UTXOs. Walks `PersistentTxo` rows scoped to
    /// `walletId` and `isSpent == false`, copies the account-tag
    /// fields off the parent `PersistentAccount`, and emits one row
    /// per UTXO. Returns `(nil, 0)` for empty input — Rust treats
    /// `null` + `count == 0` as "no UTXOs to restore".
    ///
    /// Per-row script_pubkey buffers and the outer array are tracked
    /// on `allocation` so `loadWalletListFree` can release them.
    /// Rows whose `outpoint` payload isn't 32 bytes are skipped — the
    /// model stores it as `Data` (`outpoint: Data`) and bad data
    /// shouldn't crash the FFI handoff.
    /// Build the per-wallet UTXO restore buffer from a list of
    /// `PersistentTxo` rows already bucketed for this wallet by the
    /// caller. The bucketing pass in `loadWalletList` does the
    /// SwiftData fetch once for the whole batch (legacy empty-walletId
    /// rows route via `account.wallet.walletId`), so this function is
    /// pure marshalling.
    private func buildUtxoRestoreBuffer(
        rows: [PersistentTxo],
        allocation: LoadAllocation
    ) -> (UnsafeMutablePointer<UtxoRestoreEntryFFI>?, Int, Bool) {
        if rows.isEmpty {
            return (nil, 0, false)
        }
        let buf = UnsafeMutablePointer<UtxoRestoreEntryFFI>.allocate(capacity: rows.count)
        var written = 0
        for record in rows {
            guard let account = record.account else { continue }
            // `outpoint` on `PersistentTxo` is 36 bytes (32-byte txid
            // followed by LE u32 vout) — composed via
            // `makeOutpoint(txid:vout:)`. Use the dedicated `txid`
            // accessor, which prefers `transaction.txid` and falls
            // back to `outpoint.prefix(32)` so storage-explorer rows
            // and the FFI handoff agree on the same 32-byte identity.
            //
            // A row whose `txid` doesn't measure 32 bytes is corrupt
            // by construction (the model guarantees the prefix on
            // every write). Treat it the same way as the corrupt
            // `accountType` case below — abort the whole load so the
            // caller can surface the error rather than silently
            // under-restoring the funds set. Symmetric handling
            // keeps the restore contract uniform.
            let txid = record.txid
            guard txid.count == 32 else {
                SDKLogger.event(
                    "persistence_wallet_load_validation_failed",
                    category: .persistence,
                    severity: .error,
                    fields: [
                        "actual_length": .integer(Int64(txid.count)),
                        "expected_length": .integer(32),
                        "reason": .publicText("utxo_txid_length"),
                    ]
                )
                buf.deallocate()
                return (nil, 0, true)
            }
            // Reject UTXOs whose parent `accountType` (UInt32) doesn't
            // fit in `u8`. Truncating would silently wrap a corrupt
            // 0x100+ value into a potentially-valid tag in 0–255 and
            // bypass Rust's `try_from_u8` validation. Drop-and-continue
            // would also silently under-restore the funds set, so we
            // signal `errored = true` and let `loadWalletList` fail
            // the whole callback — the persisted snapshot is corrupt.
            guard let typeTagByte = UInt8(exactly: account.accountType) else {
                SDKLogger.event(
                    "persistence_wallet_load_validation_failed",
                    category: .persistence,
                    severity: .error,
                    fields: [
                        "account_type": .unsignedInteger(UInt64(account.accountType)),
                        "reason": .publicText("utxo_account_type_out_of_range"),
                    ]
                )
                buf.deallocate()
                return (nil, 0, true)
            }

            // Allocate + copy the script_pubkey bytes. Empty scripts
            // pass through with a null pointer + zero len.
            let scriptBytes = record.scriptPubKey
            let scriptPtr: UnsafePointer<UInt8>?
            let scriptLen = scriptBytes.count
            if scriptLen > 0 {
                let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: scriptLen)
                scriptBytes.copyBytes(to: buffer, count: scriptLen)
                allocation.scalarBuffers.append((buffer, scriptLen))
                scriptPtr = UnsafePointer(buffer)
            } else {
                scriptPtr = nil
            }

            var utxo = UtxoRestoreEntryFFI()
            // Tag fields are FFI-typed `u8` and validated via
            // `try_from_u8` on the Rust side; pass the exact byte
            // we just guarded above.
            utxo.type_tag = typeTagByte
            utxo.standard_tag = account.standardTag
            utxo.account_index = account.accountIndex
            utxo.registration_index = account.registrationIndex
            utxo.key_class = account.keyClass
            copyBytes(account.userIdentityId, into: &utxo.user_identity_id)
            copyBytes(account.friendIdentityId, into: &utxo.friend_identity_id)
            copyBytes(txid, into: &utxo.prev_txid)
            utxo.vout = record.vout
            utxo.value_duffs = record.amount
            utxo.script_pubkey = scriptPtr
            utxo.script_pubkey_len = UInt(scriptLen)
            utxo.height = record.height
            utxo.is_coinbase = record.isCoinbase
            utxo.is_confirmed = record.isConfirmed
            utxo.is_instantlocked = record.isInstantLocked
            utxo.is_locked = record.isLocked
            // The creating transaction's row, copied as-is: the loader
            // raises a coin that lags its own transaction's confirmation.
            // A placeholder parent row carries context 0 and adds nothing.
            utxo.parent_context = record.transaction?.context ?? 0
            utxo.parent_block_height = record.transaction?.blockHeight ?? 0
            buf[written] = utxo
            written += 1
        }
        if written == 0 {
            buf.deallocate()
            return (nil, 0, false)
        }
        allocation.utxoArrays.append((buf, written))
        return (buf, written, false)
    }

    /// Build a contiguous `[AccountAddressPoolFFI]` buffer for one
    /// wallet's persisted core address pools
    private func buildCoreAddressPoolBuffer(
        accounts: [PersistentAccount],
        allocation: LoadAllocation
    ) -> (UnsafeMutablePointer<AccountAddressPoolFFI>?, Int, Bool) {
        var groups: [(account: PersistentAccount, poolTypeTag: UInt8, rows: [PersistentCoreAddress])] = []
        for account in accounts {
            if account.coreAddresses.isEmpty { continue }
            var byPool: [UInt8: [PersistentCoreAddress]] = [:]
            for addr in account.coreAddresses {
                byPool[addr.poolTypeTag, default: []].append(addr)
            }
            for (tag, rows) in byPool.sorted(by: { $0.key < $1.key }) {
                groups.append((account, tag, rows))
            }
        }
        if groups.isEmpty {
            return (nil, 0, false)
        }

        let buf = UnsafeMutablePointer<AccountAddressPoolFFI>.allocate(capacity: groups.count)
        var written = 0
        for group in groups {
            let account = group.account
            guard let typeTagByte = UInt8(exactly: account.accountType) else {
                SDKLogger.event(
                    "persistence_wallet_load_validation_failed",
                    category: .persistence,
                    severity: .error,
                    fields: [
                        "account_type": .unsignedInteger(UInt64(account.accountType)),
                        "reason": .publicText("address_pool_account_type_out_of_range"),
                    ]
                )
                buf.deallocate()
                return (nil, 0, true)
            }

            // Inner CoreAddressEntryFFI array — one row per address.
            let rowBuf = UnsafeMutablePointer<CoreAddressEntryFFI>.allocate(
                capacity: group.rows.count
            )
            for (j, row) in group.rows.enumerated() {
                var e = CoreAddressEntryFFI()
                // Copy the typed key bytes (<= 48) into the fixed slot and
                // record their length + curve tag. A row whose stored key
                // somehow exceeds the slot is emitted with no key rather
                // than truncated. Pure marshalling — the Rust side decides.
                if row.publicKey.count <= MemoryLayout.size(ofValue: e.public_key) {
                    copyBytes(row.publicKey, into: &e.public_key)
                    e.public_key_len = UInt8(row.publicKey.count)
                    e.key_type_tag = row.keyType
                } else {
                    e.public_key_len = 0
                    e.key_type_tag = 0
                }
                e.pool_type_tag = group.poolTypeTag
                e.address_index = row.addressIndex
                e.is_used = row.isUsed
                e.address_base58 = UnsafePointer(
                    duplicateCString(row.address, allocation: allocation)
                )
                e.derivation_path = UnsafePointer(
                    duplicateCString(row.derivationPath, allocation: allocation)
                )
                rowBuf[j] = e
            }
            allocation.coreAddressEntryArrays.append((rowBuf, group.rows.count))

            var spec = AccountSpecFFI()
            spec.type_tag = typeTagByte
            spec.standard_tag = account.standardTag
            spec.index = account.accountIndex
            spec.registration_index = account.registrationIndex
            spec.key_class = account.keyClass
            copyBytes(account.userIdentityId, into: &spec.user_identity_id)
            copyBytes(account.friendIdentityId, into: &spec.friend_identity_id)
            spec.account_xpub_bytes = nil
            spec.account_xpub_bytes_len = 0

            var pool = AccountAddressPoolFFI()
            pool.account = spec
            pool.pool_type_tag = group.poolTypeTag
            pool.addresses_ptr = UnsafePointer(rowBuf)
            pool.addresses_count = UInt(group.rows.count)
            buf[written] = pool
            written += 1
        }
        allocation.coreAddressPoolArrays.append((buf, written))
        return (buf, written, false)
    }

    /// Build a contiguous `[AssetLockEntryFFI]` buffer for one wallet's
    /// tracked asset locks. Walks `PersistentAssetLock` rows scoped to
    /// `walletId`, copies the consensus-encoded transaction + optional
    /// bincode-encoded proof into Swift-owned heap buffers, and emits
    /// one row per lock. Returns `(nil, 0)` for empty input — Rust
    /// treats `null` + `count == 0` as "no tracked locks to restore".
    ///
    /// Per-row transaction/proof buffers and the outer array are
    /// tracked on `allocation` so `loadWalletListFree` releases them.
    /// Rows whose `outPointHex` doesn't parse back to 36 bytes are
    /// skipped — the model writes them in a known shape, so a
    /// mismatch indicates corruption, and there is no valid outpoint
    /// to hand to Rust.
    private func buildAssetLockRestoreBuffer(
        rows: [AssetLockEntrySnapshot],
        allocation: LoadAllocation
    ) -> (UnsafeMutablePointer<AssetLockEntryFFI>?, Int) {
        if rows.isEmpty {
            return (nil, 0)
        }
        let buf = UnsafeMutablePointer<AssetLockEntryFFI>.allocate(capacity: rows.count)
        var written = 0
        for record in rows {
            // Parse `<txid_hex>:<vout>` back into the 36-byte raw form
            // the Rust side expects. Any parse failure drops the row
            // — we can't manufacture a valid outpoint and a malformed
            // row indicates an old / corrupt snapshot.
            guard let outPoint = decodeOutPointHex(record.outPointHex) else {
                SDKLogger.event(
                    "persistence_asset_lock_row_skipped",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "outpoint_reference": .referenceString(record.outPointHex),
                        "reason": .publicText("malformed_outpoint"),
                    ]
                )
                continue
            }

            // Allocate + copy the transaction bytes (Rust-owned for
            // the callback window via the allocation).
            let txBytes = record.transactionBytes
            let txPtr: UnsafePointer<UInt8>?
            let txLen = txBytes.count
            if txLen > 0 {
                let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: txLen)
                txBytes.copyBytes(to: buffer, count: txLen)
                allocation.scalarBuffers.append((buffer, txLen))
                txPtr = UnsafePointer(buffer)
            } else {
                // A row with no transaction bytes is broken — Rust's
                // load path will reject it; drop here.
                SDKLogger.event(
                    "persistence_asset_lock_row_skipped",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "outpoint_reference": .referenceString(record.outPointHex),
                        "reason": .publicText("empty_transaction"),
                    ]
                )
                continue
            }

            // Optional proof bytes.
            let proofPtr: UnsafePointer<UInt8>?
            let proofLen: Int
            if let bytes = record.proofBytes, !bytes.isEmpty {
                let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: bytes.count)
                bytes.copyBytes(to: buffer, count: bytes.count)
                allocation.scalarBuffers.append((buffer, bytes.count))
                proofPtr = UnsafePointer(buffer)
                proofLen = bytes.count
            } else {
                proofPtr = nil
                proofLen = 0
            }

            var entry = AssetLockEntryFFI()
            copyBytes(outPoint, into: &entry.out_point)
            entry.transaction_bytes = txPtr
            entry.transaction_bytes_len = UInt(txLen)
            // BIP44 account the funding tx was built from, captured
            // on every upsert. The Rust load path uses this value to
            // route the unresolved record back into the matching
            // `standard_bip44_accounts[account_index]` bucket — a
            // wrong value silently drops the record, which broke
            // restore for any wallet that funded an asset lock from
            // a non-zero account index. Pre-feature rows default to
            // 0 (matches the previous behavior; the only realistic
            // common case).
            entry.account_index = UInt32(bitPattern: record.accountIndexRaw)
            // Exact (not clamping) conversion: a corrupt persisted row
            // with `fundingTypeRaw` or `statusRaw` outside `0...255`
            // would be silently coerced to a valid-looking enum value
            // by `UInt8(clamping:)` (negative → 0 = Built / IdentityRegistration,
            // >255 → 255 = sentinel). Either drops or rewrites the
            // asset-lock's effective state. Skip the row instead,
            // logged loudly so an operator can see and fix the bad row.
            guard let fundingType = UInt8(exactly: record.fundingTypeRaw) else {
                SDKLogger.event(
                    "persistence_asset_lock_row_skipped",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "funding_type": .integer(Int64(record.fundingTypeRaw)),
                        "outpoint_reference": .referenceString(record.outPointHex),
                        "reason": .publicText("funding_type_out_of_range"),
                    ]
                )
                continue
            }
            guard let status = UInt8(exactly: record.statusRaw) else {
                SDKLogger.event(
                    "persistence_asset_lock_row_skipped",
                    category: .persistence,
                    severity: .warning,
                    fields: [
                        "outpoint_reference": .referenceString(record.outPointHex),
                        "reason": .publicText("status_out_of_range"),
                        "status": .integer(Int64(record.statusRaw)),
                    ]
                )
                continue
            }
            entry.funding_type = fundingType
            entry.identity_index = UInt32(bitPattern: record.identityIndexRaw)
            entry.amount_duffs = UInt64(bitPattern: record.amountDuffs)
            entry.status = status
            entry.proof_bytes = proofPtr
            entry.proof_bytes_len = UInt(proofLen)
            buf[written] = entry
            written += 1
        }
        if written == 0 {
            buf.deallocate()
            return (nil, 0)
        }
        allocation.assetLockArrays.append((buf, written))
        return (buf, written)
    }

    /// The 36-byte outpoints spent by this wallet's unresolved asset locks
    /// (`statusRaw < 2`), decoded from the funding transaction each lock row
    /// carries. Deduplicated, since two locks built from the same UTXO name
    /// the same outpoint and the caller does one fetch per element.
    ///
    /// The bytes come from `PersistentAssetLock.transactionBytes`, not from a
    /// `PersistentTransaction` row: a Built / Broadcast lock whose own
    /// transaction never reached the transaction table is precisely the state
    /// this path exists for, and its input can still have been taken by a
    /// confirmed spender. Requiring the row would skip that lock and leave
    /// the restored conflict map blind — the startup proof-wait this branch
    /// is fixing. The lock row is also the authoritative copy: it is what
    /// `buildAssetLockRestoreBuffer` hands Rust, and a row without those
    /// bytes is dropped there as broken.
    ///
    /// The relationship cannot answer this either: `PersistentTransaction.
    /// inputs` is the inverse of `PersistentTxo.spendingTransaction`, so for
    /// exactly the case that matters — the outpoint taken by a *different*
    /// transaction — it points at the winner and the lock's own edge is
    /// absent.
    private func unresolvedAssetLockInputs(walletId: Data) -> [Data] {
        let descriptor = FetchDescriptor<PersistentAssetLock>(
            predicate: #Predicate { entry in
                entry.walletId == walletId && entry.statusRaw < 2
            }
        )
        guard let locks = try? backgroundContext.fetch(descriptor), !locks.isEmpty else {
            return []
        }
        // The decoder's network argument only shapes the address rendering,
        // which this caller discards — the outpoints decode identically on
        // any network. A legacy wallet row whose network was never resolved
        // must not lose its conflict evidence over a cosmetic parameter, so
        // default rather than bail (the sibling load-path builders tolerate
        // a nil network the same way).
        let network = walletNetwork(walletId: walletId) ?? .testnet

        var outpoints: [Data] = []
        var seen = Set<Data>()
        for lock in locks {
            guard !lock.transactionBytes.isEmpty,
                  let decoded = try? TransactionDecoder.decode(
                      lock.transactionBytes,
                      network: network
                  )
            else { continue }

            for input in decoded.inputs {
                guard input.prevTxid.count == 32 else { continue }
                let key = PersistentTxo.makeOutpoint(txid: input.prevTxid, vout: input.prevVout)
                if seen.insert(key).inserted {
                    outpoints.append(key)
                }
            }
        }
        return outpoints
    }

    /// The transactions of every wallet that no block holds yet and whose
    /// bytes the store has; a stub row has none. An InstantSend-locked one
    /// counts: `spendIsInBlock` withholds `isSpent` for it too.
    private func unconfirmedTransactions() throws -> [PersistentTransaction] {
        let inBlock = TransactionContextType.inBlock.rawValue
        var descriptor = FetchDescriptor<PersistentTransaction>(
            predicate: #Predicate { $0.context < inBlock && $0.blockHeight == 0 }
        )
        // Read by `walletOwnsTransaction` for every wallet.
        descriptor.relationshipKeyPathsForPrefetching = [
            \.involvedAccounts, \.outputs, \.inputs, \.pendingInputs,
        ]
        return try modelFetcher.fetch(descriptor, in: backgroundContext)
            .filter { $0.txid.count == 32 && !$0.transactionData.isEmpty }
    }

    /// Hand Rust what it needs to apply and broadcast the wallet's unconfirmed
    /// sends again (see `ClientWalletStartState::unconfirmed_outgoing_txs`).
    ///
    /// Why this is needed at all: `spendIsInBlock` deliberately withholds
    /// `isSpent` from an input whose spender is only in the mempool, because
    /// that sighting is reversible by eviction. The UTXO restore therefore
    /// hands the input back as spendable, and the balance re-counts the coin.
    ///
    /// The sends are found from the coin side: a transaction is offered while
    /// one of the wallet's unspent coins names it as its spender. The wallet's
    /// other unconfirmed transactions go along, and so do the rows of the coins
    /// that all of them spend. Rust decides from these in which order the sends
    /// are replayed and which are not: the funding transaction of an asset
    /// lock, a send that can never confirm and one that is too old.
    ///
    /// `unspentCoins` are the rows the caller already fetched and sorted by
    /// wallet, legacy rows without a `walletId` included.
    private func restoreUnconfirmedTransactions(
        _ unconfirmed: [PersistentTransaction],
        of walletId: Data,
        unspentCoins: [PersistentTxo],
        into entry: inout WalletRestoreEntryFFI,
        allocation: LoadAllocation
    ) throws {
        let spenders = Set(unspentCoins.compactMap { $0.spendingTransaction?.txid })
        let sends = unconfirmed.filter { spenders.contains($0.txid) }
        let related = unconfirmed.filter {
            !spenders.contains($0.txid) && Self.walletOwnsTransaction(walletId: walletId, transaction: $0)
        }

        let (sendRecords, sendCount) = unconfirmedRecordBuffer(sends, allocation: allocation)
        entry.unconfirmed_outgoing_tx_records = sendRecords
        entry.unconfirmed_outgoing_tx_records_count = sendCount
        let (relatedRecords, relatedCount) = unconfirmedRecordBuffer(related, allocation: allocation)
        entry.unconfirmed_related_tx_records = relatedRecords
        entry.unconfirmed_related_tx_records_count = relatedCount

        let coins = try spentCoins(of: sends + related, walletId: walletId)
        guard !coins.isEmpty else { return }
        let buf = UnsafeMutablePointer<UnconfirmedInputCoinFFI>.allocate(capacity: coins.count)
        buf.initialize(from: coins, count: coins.count)
        allocation.unconfirmedInputCoinArrays.append((buf, coins.count))
        entry.unconfirmed_input_coins = UnsafePointer(buf)
        entry.unconfirmed_input_coins_count = UInt(coins.count)
    }

    private func unconfirmedRecordBuffer(
        _ rows: [PersistentTransaction],
        allocation: LoadAllocation
    ) -> (UnsafePointer<UnconfirmedOutgoingTxRecordFFI>?, UInt) {
        guard !rows.isEmpty else { return (nil, 0) }
        let records = rows.map { row in
            let body = UnsafeMutablePointer<UInt8>.allocate(capacity: row.transactionData.count)
            row.transactionData.copyBytes(to: body, count: row.transactionData.count)
            allocation.scalarBuffers.append((body, row.transactionData.count))
            var record = UnconfirmedOutgoingTxRecordFFI()
            // Rust refuses bytes that do not hash to the row's txid.
            copyBytes(row.txid, into: &record.txid)
            record.tx_bytes = body
            record.tx_bytes_len = UInt(row.transactionData.count)
            record.first_seen = row.firstSeen
            return record
        }
        let buf = UnsafeMutablePointer<UnconfirmedOutgoingTxRecordFFI>.allocate(capacity: records.count)
        buf.initialize(from: records, count: records.count)
        allocation.unconfirmedTxRecordArrays.append((buf, records.count))
        return (UnsafePointer(buf), UInt(records.count))
    }

    /// The wallet's coins that `transactions` spend and that have a linked
    /// spender, each with what that spender's row says to this wallet: its
    /// block can count for another wallet only. The inputs come from the
    /// bytes, not from `inputs`: a coin that another transaction took is linked
    /// to that one. Bytes that cannot be decoded name no coin; Rust drops them.
    private func spentCoins(
        of transactions: [PersistentTransaction], walletId: Data
    ) throws -> [UnconfirmedInputCoinFFI] {
        // The network only shapes the addresses, which nothing here reads.
        let network = walletNetwork(walletId: walletId) ?? .testnet
        let outpoints = transactions.flatMap { row in
            let decoded = try? TransactionDecoder.decode(row.transactionData, network: network)
            return (decoded?.inputs ?? [])
                .filter { $0.prevTxid.count == 32 }
                .map { PersistentTxo.makeOutpoint(txid: $0.prevTxid, vout: $0.prevVout) }
        }
        var rows: [UnconfirmedInputCoinFFI] = []
        var contexts: [Data: SharedTransactionContextFFI] = [:]
        for chunk in Self.chunked(Self.uniqueInOrder(outpoints)) {
            var descriptor = FetchDescriptor<PersistentTxo>(
                predicate: #Predicate { chunk.contains($0.outpoint) }
            )
            descriptor.relationshipKeyPathsForPrefetching = [\.account, \.spendingTransaction]
            for coin in try modelFetcher.fetch(descriptor, in: backgroundContext)
            where Self.resolvedWalletId(of: coin) == walletId {
                guard let spender = coin.spendingTransaction else { continue }
                var row = UnconfirmedInputCoinFFI()
                copyBytes(coin.outpoint, into: &row.outpoint)
                copyBytes(spender.txid, into: &row.spending_txid)
                let judged = try contexts[spender.txid] ?? context(of: spender, for: walletId)
                contexts[spender.txid] = judged
                row.spender_context = judged.context
                row.spender_block_height = judged.in_block ? spender.blockHeight : 0
                rows.append(row)
            }
        }
        return rows
    }

    /// Build the per-wallet `UnresolvedAssetLockTxRecordFFI` array
    /// for the load callback: one entry per `PersistentAssetLock` row
    /// at `statusRaw < 2` (Built / Broadcast) whose funding tx has a
    /// matching `PersistentTransaction` row, plus one entry for each
    /// settled spender of those locks' inputs. Returns `(nil, 0)` when
    /// there are no eligible rows.
    ///
    /// The Rust side reads each row and re-inserts the decoded
    /// transaction into the matching account's in-memory
    /// `transactions()` map. That serves two consumers with one
    /// mechanism: the next chain-lock event can promote the funding
    /// records via `apply_chain_lock`, and the double-spend screen in
    /// `resume_asset_lock` — which reads live history, empty at load
    /// apart from this array — can see a confirmed sibling that
    /// already took a lock's input. Restoring the spenders as ordinary
    /// records rather than a snapshot keeps the evidence live:
    /// promotion and reorg demotion both reach it, so a provisional
    /// conflict verdict can actually resolve. See
    /// `restore_unresolved_asset_lock_tx_records` for the Rust-side
    /// contract.
    ///
    /// Rows with no matching `PersistentTransaction` (e.g. an
    /// orphaned asset-lock row whose tx never made it into the
    /// transaction table) are skipped — the Rust side has no way to
    /// reconstruct a transaction without its consensus bytes, so
    /// projecting an empty row would just bloat the FFI surface.
    private func buildUnresolvedAssetLockTxRecordBuffer(
        walletId: Data,
        allocation: LoadAllocation
    ) -> (UnsafeMutablePointer<UnresolvedAssetLockTxRecordFFI>?, Int) {
        // Filter to `statusRaw < 2` so already-IS-locked /
        // already-chain-locked rows don't end up in the array —
        // those locks have their proof bytes persisted on the
        // `PersistentAssetLock` row and the Rust side doesn't need
        // the funding tx in the in-memory map to use them.
        let descriptor = FetchDescriptor<PersistentAssetLock>(
            predicate: #Predicate { entry in
                entry.walletId == walletId && entry.statusRaw < 2
            }
        )
        guard let locks = try? backgroundContext.fetch(descriptor), !locks.isEmpty else {
            return (nil, 0)
        }

        // Project one `PersistentTransaction` row into an FFI entry,
        // staging its consensus bytes on the allocation (freed by
        // `LoadAllocation.release()` after Rust returns). A stub row
        // whose real upsert never arrived has no bytes and is skipped.
        func recordEntry(
            for txRow: PersistentTransaction, accountIndex: UInt32
        ) -> UnresolvedAssetLockTxRecordFFI? {
            let txBytes = txRow.transactionData
            // Unread, the context is no evidence of a block.
            let context = try? context(of: txRow, for: walletId)
            guard !txBytes.isEmpty else { return nil }
            let txBuf = UnsafeMutablePointer<UInt8>.allocate(capacity: txBytes.count)
            txBytes.copyBytes(to: txBuf, count: txBytes.count)
            allocation.scalarBuffers.append((txBuf, txBytes.count))
            var entry = UnresolvedAssetLockTxRecordFFI()
            entry.account_index = accountIndex
            entry.tx_bytes = txBuf
            entry.tx_bytes_len = UInt(txBytes.count)
            entry.context_raw = context?.context ?? 0
            if context?.in_block == true {
                entry.block_height = txRow.blockHeight
                if let hash = txRow.blockHash, hash.count == 32 {
                    withUnsafeMutableBytes(of: &entry.block_hash) { raw in
                        raw.copyBytes(from: hash)
                    }
                }
                entry.block_timestamp = UInt64(txRow.blockTimestamp)
            }
            entry.first_seen = txRow.firstSeen
            return entry
        }

        var entries: [UnresolvedAssetLockTxRecordFFI] = []
        var emittedTxids = Set<Data>()

        for lock in locks {
            guard let outpoint = decodeOutPointHex(lock.outPointHex) else {
                continue
            }
            // `PersistentAssetLock.outPointHex` carries the txid in
            // display order; `PersistentTransaction.txid` is wire order
            // — the flip `decodeOutPointHex` already performs.
            let txidData = Data(outpoint.prefix(32))
            guard !emittedTxids.contains(txidData) else { continue }
            let txDescriptor = FetchDescriptor<PersistentTransaction>(
                predicate: #Predicate { $0.txid == txidData }
            )
            // Use the row's persisted `accountIndexRaw` — the Rust
            // side routes by this index and silently drops the restore
            // if the account doesn't exist, so passing the actual
            // funding account is load-bearing for any wallet that
            // funded an asset lock from a non-zero account index.
            guard let txRow = try? backgroundContext.fetch(txDescriptor).first,
                  let entry = recordEntry(
                      for: txRow,
                      accountIndex: UInt32(bitPattern: lock.accountIndexRaw)
                  )
            else { continue }
            entries.append(entry)
            emittedTxids.insert(txidData)
        }

        // The settled spenders of the locks' inputs ride the same array.
        // Scope: settled only (`context >= 2`) — the same minimum-surface
        // rule as `statusRaw < 2` above; an unsettled sighting can still
        // be replaced and the screen deliberately ignores it, so shipping
        // it would widen the restore for nothing. Which contexts count as
        // final stays Rust's call; this only bounds the payload.
        for key in unresolvedAssetLockInputs(walletId: walletId) {
            var txoDescriptor = FetchDescriptor<PersistentTxo>(
                predicate: #Predicate { $0.outpoint == key }
            )
            txoDescriptor.fetchLimit = 1
            txoDescriptor.relationshipKeyPathsForPrefetching = [\.spendingTransaction]
            guard let txo = try? backgroundContext.fetch(txoDescriptor).first,
                  Self.resolvedWalletId(of: txo) == walletId,
                  let spender = txo.spendingTransaction,
                  Self.spendIsInBlock(spender),
                  !emittedTxids.contains(spender.txid)
            else { continue }
            let accountIndex = txo.account?.accountIndex ?? 0
            guard let entry = recordEntry(for: spender, accountIndex: accountIndex) else {
                continue
            }
            entries.append(entry)
            emittedTxids.insert(spender.txid)
        }

        guard !entries.isEmpty else { return (nil, 0) }
        let buf = UnsafeMutablePointer<UnresolvedAssetLockTxRecordFFI>.allocate(
            capacity: entries.count
        )
        buf.initialize(from: entries, count: entries.count)
        allocation.unresolvedAssetLockTxRecordArrays.append((buf, entries.count))
        return (buf, entries.count)
    }

    /// Stage this wallet's persisted provider special transactions
    /// (ProRegTx / ProUpServTx / ProUpRegTx / ProUpRevTx — `transactionTypeKind`
    /// 2...5) so the Rust load path re-inserts them onto the provider-key
    /// accounts and rust-dashcore #876 retention keeps them resident.
    /// Without this the masternode-list aggregation is empty after a
    /// restart until a rescan re-processes the blocks.
    ///
    /// Scoped to the wallet through `involvedAccounts` (provider txs create
    /// no TXOs, so they're payload-only matches carried by that
    /// many-to-many). Mirrors `buildUnresolvedAssetLockTxRecordBuffer`; the
    /// `tx_bytes` buffers live in `allocation.scalarBuffers` and the array
    /// in `allocation.providerSpecialTxRecordArrays`, both freed by
    /// `release()`.
    private func buildProviderSpecialTxRestoreBuffer(
        walletId: Data,
        allocation: LoadAllocation
    ) -> (UnsafeMutablePointer<ProviderSpecialTxRestoreEntryFFI>?, Int) {
        // Provider special-tx kinds are the contiguous discriminant range
        // 2...5 (ProviderRegistration=2 … ProviderUpdateRevocation=5).
        let descriptor = FetchDescriptor<PersistentTransaction>(
            predicate: #Predicate { tx in
                tx.transactionTypeKind >= 2 && tx.transactionTypeKind <= 5
            }
        )
        guard let providerTxs = try? backgroundContext.fetch(descriptor),
              !providerTxs.isEmpty
        else {
            return (nil, 0)
        }

        // Scope through an explicitly involved provider-key account. Merely
        // sharing a wallet is insufficient: a provider-kind record observed
        // on a Standard account must not leak into unrelated provider state.
        // AccountTypeTagFFI 8...11 are Voting / Owner / Operator / Platform.
        let scoped = providerTxs.filter { tx in
            Self.shouldRestoreProviderSpecialTransaction(
                walletId: walletId,
                involvedAccounts: tx.involvedAccounts.map {
                    (walletId: $0.wallet.walletId, accountType: $0.accountType)
                }
            )
        }.sorted { lhs, rhs in
            if lhs.blockHeight != rhs.blockHeight {
                return lhs.blockHeight < rhs.blockHeight
            }
            if lhs.hasBlockPosition != rhs.hasBlockPosition {
                return lhs.hasBlockPosition && !rhs.hasBlockPosition
            }
            if lhs.blockPosition != rhs.blockPosition {
                return lhs.blockPosition < rhs.blockPosition
            }
            return lhs.firstSeen < rhs.firstSeen
        }
        guard !scoped.isEmpty else { return (nil, 0) }

        let buf = UnsafeMutablePointer<ProviderSpecialTxRestoreEntryFFI>.allocate(
            capacity: scoped.count
        )
        var written = 0
        for txRow in scoped {
            let txBytes = txRow.transactionData
            guard !txBytes.isEmpty else {
                // Stub row whose real upsert never landed — skip rather
                // than emit an undecodable buffer.
                continue
            }

            let txBuf = UnsafeMutablePointer<UInt8>.allocate(capacity: txBytes.count)
            txBytes.copyBytes(to: txBuf, count: txBytes.count)
            allocation.scalarBuffers.append((txBuf, txBytes.count))

            var entry = ProviderSpecialTxRestoreEntryFFI()
            entry.tx_bytes = txBuf
            entry.tx_bytes_len = UInt(txBytes.count)
            entry.context_raw = txRow.context
            entry.block_height = txRow.blockHeight
            if let hash = txRow.blockHash, hash.count == 32 {
                withUnsafeMutableBytes(of: &entry.block_hash) { raw in
                    raw.copyBytes(from: hash)
                }
            }
            entry.block_timestamp = UInt64(txRow.blockTimestamp)
            entry.block_position = txRow.blockPosition
            entry.has_block_position = txRow.hasBlockPosition
            entry.first_seen = txRow.firstSeen
            buf[written] = entry
            written += 1
        }
        if written == 0 {
            buf.deallocate()
            return (nil, 0)
        }
        allocation.providerSpecialTxRecordArrays.append((buf, written))
        return (buf, written)
    }

    /// Parse `<txid_hex (display order)>:<vout>` back into the 36-byte
    /// raw outpoint Rust expects (32-byte raw txid + 4-byte
    /// little-endian vout). Mirror of
    /// `PersistentAssetLock.encodeOutPoint`. Returns `nil` for any
    /// parse failure.
    private func decodeOutPointHex(_ hex: String) -> Data? {
        let parts = hex.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
        guard parts.count == 2 else { return nil }
        let txidHex = String(parts[0])
        guard let vout = UInt32(parts[1]) else { return nil }
        guard txidHex.count == 64 else { return nil }
        var txid = Data(capacity: 32)
        var idx = txidHex.startIndex
        for _ in 0..<32 {
            let end = txidHex.index(idx, offsetBy: 2)
            guard let byte = UInt8(txidHex[idx..<end], radix: 16) else { return nil }
            txid.append(byte)
            idx = end
        }
        // Reverse from display-order back to raw byte order.
        let raw = Data(txid.reversed())
        var out = Data(raw)
        out.append(contentsOf: withUnsafeBytes(of: vout.littleEndian) { Data($0) })
        return out
    }

    private func buildIdentityRestoreBuffer(
        identities: [PersistentIdentity],
        network: Network,
        addressesByOwner: [Data: [PersistentDashpayPaymentAddresses]],
        allocation: LoadAllocation
    ) -> UnsafeMutablePointer<IdentityRestoreEntryFFI>? {
        if identities.isEmpty {
            return nil
        }
        let networkRaw = network.rawValue
        let buf = UnsafeMutablePointer<IdentityRestoreEntryFFI>.allocate(
            capacity: identities.count
        )
        for (j, identity) in identities.enumerated() {
            var entry = IdentityRestoreEntryFFI()
            copyBytes(identity.identityId, into: &entry.identity_id)
            // `PersistentIdentity` stores balance / revision as Int64
            // bit-pattern (matches how `persistIdentities` writes them).
            // Round-trip them as the same UInt64 bit-pattern.
            entry.balance = UInt64(bitPattern: identity.balance)
            entry.revision = UInt64(bitPattern: identity.revision)
            entry.identity_index = identity.identityIndex
            // Status isn't persisted today (no `status` column on
            // `PersistentIdentity`); fall back to `Unknown` (0). The
            // next identity sync round will re-stamp it via the
            // identity changeset path.
            entry.status = 0

            // DPNS names — the identity's OWNED label rows, so Rust's
            // `ManagedIdentity.dpns_names` starts with every name already
            // known instead of empty. A capped (partial) username fetch
            // then only adds to that list, and no snapshot emitted before
            // the next complete fetch carries a truncated owned set that
            // `upsertDPNSNames` would read as departures. Rows retained as
            // not owned (departed names, a picked name the last snapshot
            // omitted) are not restored. Only the restoring wallet's network
            // is read, as in `upsertDPNSNames`: an identity row can be shared
            // across networks, and the names another network stored for it
            // are not this wallet's. Order: oldest acquisition first, then
            // label, so the restored list is deterministic.
            let ownedLabels = identity.dpnsNames
                .filter { $0.isOwned && $0.networkRaw == networkRaw }
                .sorted { ($0.acquiredAt, $0.label) < ($1.acquiredAt, $1.label) }
                .map(\.label)
            if ownedLabels.isEmpty {
                entry.dpns_names = nil
                entry.dpns_names_count = 0
            } else {
                let labelArray = UnsafeMutablePointer<UnsafePointer<CChar>?>.allocate(
                    capacity: ownedLabels.count
                )
                for (i, label) in ownedLabels.enumerated() {
                    labelArray[i] = UnsafePointer(duplicateCString(label, allocation: allocation))
                }
                allocation.cStringPointerArrays.append((labelArray, ownedLabels.count))
                entry.dpns_names = UnsafePointer(labelArray)
                entry.dpns_names_count = UInt(ownedLabels.count)
            }
            entry.contested_dpns_names = nil
            entry.contested_dpns_names_count = 0

            // Public keys — read the per-identity `PersistentPublicKey`
            // rows (relationship navigated directly; the rows are
            // fetched lazily by SwiftData but live in the same
            // background context as the identity row so the access is
            // synchronous). Sort by `keyId` so the BTreeMap that gets
            // built on the Rust side keeps a deterministic order.
            let sortedKeys = identity.publicKeys.sorted { $0.keyId < $1.keyId }
            if sortedKeys.isEmpty {
                entry.keys = nil
                entry.keys_count = 0
            } else {
                let keyBuf = UnsafeMutablePointer<IdentityKeyRestoreFFI>.allocate(
                    capacity: sortedKeys.count
                )
                for (k, pk) in sortedKeys.enumerated() {
                    var row = IdentityKeyRestoreFFI()
                    row.key_id = UInt32(bitPattern: pk.keyId)
                    // PersistentPublicKey stores the discriminants as
                    // `String(rawValue)` of the original `UInt8` —
                    // same shape as the `purposeEnum` /
                    // `securityLevelEnum` / `keyTypeEnum` accessors on
                    // the model. Decode back to `UInt8`; fall back to
                    // `UInt8.max` (an out-of-range sentinel) on parse
                    // failure so Rust's
                    // `KeyType::try_from(u8)` /
                    // `Purpose::try_from(u8)` /
                    // `SecurityLevel::try_from(u8)` rejects the row
                    // and `build_identity_public_keys` drops it. The
                    // prior fallback (`?? 0`) silently coerced
                    // corrupt rows into ECDSA_SECP256K1 / AUTHENTICATION
                    // / MASTER — a far worse outcome than a clean
                    // skip-and-continue.
                    row.key_type = UInt8(pk.keyType) ?? UInt8.max
                    row.purpose = UInt8(pk.purpose) ?? UInt8.max
                    row.security_level = UInt8(pk.securityLevel) ?? UInt8.max
                    row.read_only = pk.readOnly

                    // Allocate a dedicated byte buffer for the public
                    // key data. Same lifetime convention as xpub
                    // bytes — released by `LoadAllocation.release`
                    // via the `scalarBuffers` list.
                    let len = pk.publicKeyData.count
                    if len > 0 {
                        let dataBuf = UnsafeMutablePointer<UInt8>.allocate(capacity: len)
                        pk.publicKeyData.copyBytes(to: dataBuf, count: len)
                        row.data = UnsafePointer(dataBuf)
                        row.data_len = UInt(len)
                        allocation.scalarBuffers.append((dataBuf, len))
                    } else {
                        row.data = nil
                        row.data_len = 0
                    }

                    // Mirror the contract-bounds projection into
                    // the restore row so scoped keys (DashPay's
                    // SingleContractDocumentType, and AUTHENTICATION
                    // keys bound to a contract group) come back with
                    // their full variant on cold restart instead of
                    // silently degrading to unbounded. Encoding
                    // matches `IdentityKeyEntryFFI` on the persist
                    // side:
                    //   * kind=0 → no bounds; id zeroed, doc-type null
                    //   * kind=1 → SingleContract; id meaningful
                    //   * kind=2 → SingleContractDocumentType; id +
                    //     doc-type both meaningful
                    //   * kind=3 → ContractGroup; id meaningful (a
                    //     group id), doc-type null
                    // The kind comes off the row when it was stored
                    // and from the legacy inference when it was not
                    // (`effectiveContractBoundsKind`). A kind=2 row
                    // whose doc-type went missing demotes to kind=1,
                    // the same demotion Rust performs, rather than
                    // handing the decoder a null doc-type for a
                    // variant that needs one. Id length is validated
                    // here; a row with a wrong-length id, or a kind
                    // this build does not know, falls back to "no
                    // bounds" rather than crashing FFI marshalling on
                    // the Rust side or asserting a bound we cannot
                    // describe.
                    let boundsKind = pk.effectiveContractBoundsKind
                    if (1...3).contains(boundsKind),
                        let id = pk.contractBounds?.first, id.count == 32 {
                        withUnsafeMutableBytes(of: &row.contract_bounds_id) { dst in
                            id.copyBytes(to: dst.bindMemory(to: UInt8.self).baseAddress!, count: 32)
                        }
                        let docType = pk.contractBoundsDocumentTypeName
                        if boundsKind == 2, let docType = docType, !docType.isEmpty {
                            row.contract_bounds_kind = 2
                            row.contract_bounds_document_type = UnsafePointer(
                                duplicateCString(docType, allocation: allocation)
                            )
                        } else if boundsKind == 3 {
                            row.contract_bounds_kind = 3
                            row.contract_bounds_document_type = nil
                        } else {
                            row.contract_bounds_kind = 1
                            row.contract_bounds_document_type = nil
                        }
                    } else {
                        row.contract_bounds_kind = 0
                        row.contract_bounds_document_type = nil
                    }

                    // Usage limits (protocol version 14). Without them a
                    // key registered with a budget or an expiry would come
                    // back unlimited on cold restart, and the restored
                    // identity would offer it for signing work consensus
                    // rejects. `total_budget` is credits; `expires_at` is
                    // block time in milliseconds.
                    if let totalBudget = pk.totalBudgetCredits {
                        row.total_budget_is_some = true
                        row.total_budget = totalBudget
                    } else {
                        row.total_budget_is_some = false
                        row.total_budget = 0
                    }
                    if let expiresAt = pk.expiresAtMillis {
                        row.expires_at_is_some = true
                        row.expires_at = expiresAt
                    } else {
                        row.expires_at_is_some = false
                        row.expires_at = 0
                    }

                    // A key stored as disabled restores as disabled.
                    // Without this every restored key came back active
                    // until the next key refresh from Platform. Stored
                    // as the `Int64` bit pattern of the `UInt64` block
                    // time in milliseconds (see `persistIdentityKeys`).
                    if let disabledAt = pk.disabledAt {
                        row.disabled_at_is_some = true
                        row.disabled_at = UInt64(bitPattern: disabledAt)
                    } else {
                        row.disabled_at_is_some = false
                        row.disabled_at = 0
                    }

                    keyBuf[k] = row
                }
                entry.keys = UnsafePointer(keyBuf)
                entry.keys_count = UInt(sortedKeys.count)
                allocation.identityKeyArrays.append((keyBuf, sortedKeys.count))
            }

            // DashPay contact rows — restores pending + established
            // contacts (with their contactInfo metadata) into the
            // Rust state at load. Without this, contacts re-derive
            // from chain on the first sweep and the re-establish
            // round wipes alias/note/hidden during the DIP-15
            // deferred-publish window (M3 relaunch-durability gap).
            let contactRows = identity.contactRequests
            if contactRows.isEmpty {
                entry.contacts = nil
                entry.contacts_count = 0
            } else {
                let contactBuf = UnsafeMutablePointer<ContactRequestFFI>.allocate(
                    capacity: contactRows.count
                )
                for (c, contact) in contactRows.enumerated() {
                    var row = ContactRequestFFI()
                    copyBytes(contact.ownerIdentityId, into: &row.owner_id)
                    copyBytes(contact.contactIdentityId, into: &row.contact_id)
                    row.is_outgoing = contact.isOutgoing
                    row.sender_key_index = contact.senderKeyIndex
                    row.recipient_key_index = contact.recipientKeyIndex
                    row.account_reference = contact.accountReference
                    row.core_height_created_at = contact.coreHeightCreatedAt
                    row.created_at = contact.createdAtMillis
                    row.payment_channel_broken = contact.paymentChannelBroken
                    row.is_hidden = contact.contactHidden

                    let payloads: [(Data?, WritableKeyPath<ContactRequestFFI, UnsafePointer<UInt8>?>, WritableKeyPath<ContactRequestFFI, UInt>)] = [
                        (contact.encryptedPublicKey, \.encrypted_public_key, \.encrypted_public_key_len),
                        (contact.encryptedAccountLabel, \.encrypted_account_label, \.encrypted_account_label_len),
                        (contact.autoAcceptProof, \.auto_accept_proof, \.auto_accept_proof_len),
                        (contact.encryptedShieldedAddress, \.encrypted_shielded_address, \.encrypted_shielded_address_len),
                    ]
                    for (data, ptrPath, lenPath) in payloads {
                        if let data, !data.isEmpty {
                            let buf = UnsafeMutablePointer<UInt8>.allocate(capacity: data.count)
                            data.copyBytes(to: buf, count: data.count)
                            row[keyPath: ptrPath] = UnsafePointer(buf)
                            row[keyPath: lenPath] = UInt(data.count)
                            allocation.scalarBuffers.append((buf, data.count))
                        }
                    }

                    if let alias = contact.contactAlias, !alias.isEmpty {
                        row.alias = UnsafePointer(duplicateCString(alias, allocation: allocation))
                    }
                    if let note = contact.contactNote, !note.isEmpty {
                        row.note = UnsafePointer(duplicateCString(note, allocation: allocation))
                    }
                    // Direction-specific: only the incoming row stored the
                    // contact's label, so this is null on outgoing rows.
                    if let label = contact.contactAccountLabel, !label.isEmpty {
                        row.contact_account_label = UnsafePointer(duplicateCString(label, allocation: allocation))
                    }
                    // Likewise the shielded address the wallet read from the
                    // contact's request: handed back as stored, and Rust
                    // decides on restore whether it is an address.
                    if let address = contact.contactShieldedAddress, address.count == 43 {
                        row.has_contact_shielded_address = true
                        copyBytes(address, into: &row.contact_shielded_address)
                    }

                    // The outbound-account marker, handed back as stored.
                    // Without it Rust restores no marker and rebuilds the
                    // contact's outbound account on this launch.
                    if let reference = contact.externalAccountReference {
                        row.has_external_account_reference = true
                        row.external_account_reference = reference
                    }

                    // Relationship-wide (both directions carry it): feed the
                    // DIP-15 accepted-account acceptances back so the FFI row
                    // rebuild restores them instead of resetting to empty.
                    let accepted = contact.contactAcceptedAccounts
                    if !accepted.isEmpty {
                        let buf = UnsafeMutablePointer<UInt32>.allocate(capacity: accepted.count)
                        accepted.withUnsafeBufferPointer { src in
                            buf.initialize(from: src.baseAddress!, count: accepted.count)
                        }
                        row.accepted_accounts = UnsafePointer(buf)
                        row.accepted_accounts_len = UInt(accepted.count)
                        allocation.u32Buffers.append((buf, accepted.count))
                    }

                    contactBuf[c] = row
                }
                entry.contacts = UnsafePointer(contactBuf)
                entry.contacts_count = UInt(contactRows.count)
                allocation.contactArrays.append((contactBuf, contactRows.count))
            }

            // DashPay payment history — restores the dashpay_payments map
            // at load. Without this the in-memory map starts empty and only
            // Received entries are re-derived from UTXOs, so Sent entries +
            // memos silently vanish on every relaunch (H1).
            let paymentRows = identity.dashpayPayments
            if paymentRows.isEmpty {
                entry.payments = nil
                entry.payments_count = 0
            } else {
                let paymentBuf = UnsafeMutablePointer<PaymentRestoreEntryFFI>.allocate(
                    capacity: paymentRows.count
                )
                for (c, payment) in paymentRows.enumerated() {
                    var row = PaymentRestoreEntryFFI()
                    row.txid = UnsafePointer(duplicateCString(payment.txid, allocation: allocation))
                    copyBytes(payment.counterpartyIdentityId, into: &row.counterparty_id)
                    row.amount_duffs = payment.amountDuffs
                    row.direction_raw = payment.directionRaw
                    row.status_raw = payment.statusRaw
                    if let memo = payment.memo, !memo.isEmpty {
                        row.memo = UnsafePointer(duplicateCString(memo, allocation: allocation))
                    }
                    paymentBuf[c] = row
                }
                entry.payments = UnsafePointer(paymentBuf)
                entry.payments_count = UInt(paymentRows.count)
                allocation.paymentArrays.append((paymentBuf, paymentRows.count))
            }

            // DashPay ignored senders (per-sender mute, local-only) —
            // restores the ignored_senders set at load. Without this the
            // set starts empty on relaunch and a previously-ignored
            // sender's still-on-platform immutable contactRequests re-ingest
            // on the next sweep, resurfacing the ignored sender. Each entry
            // is a bare 32-byte sender id — a flat `[u8; 32]` array, no
            // owned pointers; Swift allocates + frees the buffer (via
            // `allocation.ignoredSenderArrays`), Rust only reads + copies.
            // Drop any row with a wrong-length id BEFORE allocating (same
            // abort-on-corrupt convention as the contact-profile array).
            let ignoredRows = identity.dashpayIgnoredSenders.filter {
                $0.ignoredSenderId.count == 32
            }
            if ignoredRows.isEmpty {
                entry.ignored_senders = nil
                entry.ignored_senders_count = 0
            } else {
                let ignoredBuf = UnsafeMutablePointer<FFIByteTuple32>.allocate(
                    capacity: ignoredRows.count
                )
                for (c, row) in ignoredRows.enumerated() {
                    var idTuple: FFIByteTuple32 =
                        (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
                    copyBytes(row.ignoredSenderId, into: &idTuple)
                    ignoredBuf[c] = idTuple
                }
                entry.ignored_senders = UnsafePointer(ignoredBuf)
                entry.ignored_senders_count = UInt(ignoredRows.count)
                allocation.ignoredSenderArrays.append((ignoredBuf, ignoredRows.count))
            }

            // Cached contact profiles — restores the contact_profiles map
            // (present entries only) at load, so the requests/contacts UI
            // shows names and avatars before the first profile sweep. Same
            // ownership convention as the payments
            // array above: Swift allocates + frees (via
            // `allocation.contactProfileArrays` in `LoadAllocation.release`);
            // Rust only reads + copies out, never frees.
            // Drop any row with a wrong-length contact id BEFORE allocating —
            // `copyBytes` would otherwise zero-pad it and restore the profile
            // under a wrong key (matching the abort-on-corrupt convention the
            // UTXO restore uses). Filtering up front also keeps the fixed-
            // capacity buffer fully initialized so the count stays exact.
            let addressRows = (addressesByOwner[identity.identityId] ?? []).filter { $0.networkRaw == identity.networkRaw }
            let contactProfileRows = identity.contactProfiles.filter {
                $0.contactIdentityId.count == 32
            }
            if contactProfileRows.isEmpty {
                entry.contact_profiles = nil
                entry.contact_profiles_count = 0
            } else {
                let cpBuf = UnsafeMutablePointer<ContactProfileRestoreEntryFFI>.allocate(
                    capacity: contactProfileRows.count
                )
                for (c, profile) in contactProfileRows.enumerated() {
                    cpBuf[c] = profileRestoreRow(
                        profileIdentityId: profile.contactIdentityId,
                        displayName: profile.displayName, bio: profile.bio,
                        publicMessage: profile.publicMessage, avatarUrl: profile.avatarUrl,
                        avatarHash: profile.avatarHash, avatarFingerprint: profile.avatarFingerprint,
                        checkedAtMs: profile.checkedAtMs,
                        addressRows: addressRows, allocation: allocation)
                }
                entry.contact_profiles = UnsafePointer(cpBuf)
                entry.contact_profiles_count = UInt(contactProfileRows.count)
                allocation.contactProfileArrays.append((cpBuf, contactProfileRows.count))
            }

            // The profile the identity publishes itself, so that the wallet
            // knows it before the first DashPay sync. One row, owned like the
            // contact profiles above. None stored, or a row a removal emptied,
            // leaves it unknown.
            if let profile = identity.dashpayProfile,
               !profile.hasNoFields || addressRows.contains(where: { $0.profileIdentityId == identity.identityId }) {
                let ownBuf = UnsafeMutablePointer<ContactProfileRestoreEntryFFI>.allocate(capacity: 1)
                ownBuf.initialize(to: profileRestoreRow(
                    profileIdentityId: identity.identityId,
                    displayName: profile.displayName, bio: profile.bio,
                    publicMessage: profile.publicMessage, avatarUrl: profile.avatarUrl,
                    avatarHash: profile.avatarHash, avatarFingerprint: profile.avatarFingerprint,
                    checkedAtMs: 0,
                    addressRows: addressRows, allocation: allocation))
                entry.dashpay_profile = UnsafePointer(ownBuf)
                allocation.contactProfileArrays.append((ownBuf, 1))
            }

            buf[j] = entry
        }
        allocation.identityArrays.append((buf, identities.count))
        return buf
    }

    /// One stored profile, a contact's or the identity's own, as the row Rust
    /// restores it from. `addressRows` are the owner's address rows. The
    /// strings live in `allocation`.
    private func profileRestoreRow(
        profileIdentityId: Data,
        displayName: String?,
        bio: String?,
        publicMessage: String?,
        avatarUrl: String?,
        avatarHash: Data?,
        avatarFingerprint: Data?,
        checkedAtMs: UInt64,
        addressRows: [PersistentDashpayPaymentAddresses],
        allocation: LoadAllocation
    ) -> ContactProfileRestoreEntryFFI {
        let addresses = addressRows.first { $0.profileIdentityId == profileIdentityId }
        var row = ContactProfileRestoreEntryFFI()
        copyBytes(profileIdentityId, into: &row.contact_id)
        if let displayName, !displayName.isEmpty {
            row.display_name = UnsafePointer(duplicateCString(displayName, allocation: allocation))
        }
        if let bio, !bio.isEmpty {
            row.bio = UnsafePointer(duplicateCString(bio, allocation: allocation))
        }
        if let avatarUrl, !avatarUrl.isEmpty {
            row.avatar_url = UnsafePointer(duplicateCString(avatarUrl, allocation: allocation))
        }
        if let publicMessage, !publicMessage.isEmpty {
            row.public_message = UnsafePointer(duplicateCString(publicMessage, allocation: allocation))
        }
        // Gate the byte arrays on presence: an absent hash / fingerprint must
        // round-trip as `_present == false`, not as an all-zero value (which
        // Rust would otherwise restore as a real `Some([0u8; N])`).
        if let avatarHash, avatarHash.count == 32 {
            copyBytes(avatarHash, into: &row.avatar_hash)
            row.avatar_hash_present = true
        }
        if let avatarFingerprint, avatarFingerprint.count == 8 {
            copyBytes(avatarFingerprint, into: &row.avatar_fingerprint)
            row.avatar_fingerprint_present = true
        }
        if let address = addresses?.corePaymentAddress, address.count == 21 {
            copyBytes(address, into: &row.core_payment_address)
            row.core_payment_address_present = true
        }
        // 21 bytes for a P2PKH or P2SH address, 33 for a post-quantum one; the
        // wallet judges the bytes on restore.
        if let address = addresses?.platformPaymentAddress,
           let len = copyPlatformPaymentAddress(address, into: &row.platform_payment_address) {
            row.platform_payment_address_len = len
            row.platform_payment_address_present = true
        }
        if let address = addresses?.shieldedAddress, address.count == 43 {
            copyBytes(address, into: &row.shielded_address)
            row.shielded_address_present = true
        }
        row.checked_at_ms = checkedAtMs
        return row
    }

    /// Allocate a NUL-terminated UTF-8 c-string copy of `s` and stash
    /// it on `allocation` for release after the load callback returns.
    /// Empty strings are still allocated (round-trip with a
    /// `\0`-only buffer) — callers gate emission on `!isEmpty` before
    /// asking for one.
    private func duplicateCString(
        _ s: String,
        allocation: LoadAllocation
    ) -> UnsafeMutablePointer<CChar> {
        // `Array(s.utf8) + [0]` builds the byte sequence with the
        // trailing NUL Rust's `CStr::from_ptr` requires. We allocate
        // the pointer ourselves (rather than `strdup`) so the free
        // path can use `deallocate()` without coupling to libc.
        let utf8 = Array(s.utf8) + [0]
        let buf = UnsafeMutablePointer<CChar>.allocate(capacity: utf8.count)
        for (i, byte) in utf8.enumerated() {
            buf[i] = CChar(bitPattern: byte)
        }
        allocation.cStringBuffers.append((buf, utf8.count))
        return buf
    }

    /// Return the list of wallet ids that could be restored from
    /// SwiftData (i.e. have ≥1 account with a non-empty xpub). Used by
    /// `PlatformWalletManager.loadFromPersistor` after the FFI call
    /// succeeds so it can fetch a Swift-side handle for each wallet
    /// Rust just reconstructed.
    ///
    /// Network-scoped to match `loadWalletList()`: when `network` is
    /// non-nil the fetch is filtered to the handler's bound network so
    /// `loadFromPersistor` only requests handles for the wallets the FFI
    /// just reconstructed on this network — not sibling-network rows,
    /// whose handle lookups would miss and pollute `lastError`. When
    /// `network` is nil (legacy callers) we fall back to the unfiltered
    /// cross-network fetch, matching `loadWalletList()`.
    public func restorableWalletIds() -> [Data] {
        onQueue {
            let descriptor: FetchDescriptor<PersistentWallet>
            if let network = self.network {
                let raw = network.rawValue
                descriptor = FetchDescriptor<PersistentWallet>(
                    predicate: #Predicate { $0.networkRaw == raw }
                )
            } else {
                descriptor = FetchDescriptor<PersistentWallet>()
            }
            guard let wallets = try? backgroundContext.fetch(descriptor) else {
                return []
            }
            return wallets
                .filter { w in
                    w.accounts.contains { ($0.accountExtendedPubKeyBytes?.isEmpty == false) }
                }
                .map { $0.walletId }
        }
    }

    /// Release all allocations for a given load-callback result.
    func loadWalletListFree(entries: UnsafeRawPointer?) {
        onQueue {
            guard let entries = entries,
                  let allocation = loadAllocations.removeValue(forKey: entries) else {
                return
            }
            allocation.release()
        }
    }

    /// Outstanding load-call allocations keyed by the entries pointer
    /// we handed to Rust. Drained by `loadWalletListFree`.
    private var loadAllocations: [UnsafeRawPointer: LoadAllocation] = [:]

    // MARK: - Tracked (wallet-independent) masternodes

    /// One tracked-masternode row crossing the persistence boundary.
    struct TrackedMasternodeRow {
        let proTxHash: Data
        let label: String?
        let addedAt: UInt64
        let snapshotJSON: String
    }

    /// Replace the stored tracked-masternode set for `networkRaw` with
    /// `rows` (whole-set semantics, mirroring the Rust trait contract).
    ///
    /// Registry writes arrive OUTSIDE Rust `store()` rounds and use their own
    /// context, so this method always saves before returning success. An
    /// unrelated wallet changeset can therefore neither absorb nor roll back
    /// a tracked-node mutation.
    func persistTrackedMasternodes(networkRaw: UInt32, rows: [TrackedMasternodeRow]) -> Bool {
        onQueue {
            do {
                let existing = try trackedMasternodeContext.fetch(
                    FetchDescriptor<PersistentTrackedMasternode>(
                        predicate: #Predicate { $0.networkRaw == networkRaw }
                    )
                )
                var stale: [Data: PersistentTrackedMasternode] = [:]
                for row in existing {
                    stale[row.proTxHash] = row
                }
                for row in rows {
                    if let found = stale.removeValue(forKey: row.proTxHash) {
                        found.label = row.label
                        found.addedAt = row.addedAt
                        found.snapshotJSON = row.snapshotJSON
                    } else {
                        trackedMasternodeContext.insert(PersistentTrackedMasternode(
                            networkRaw: networkRaw,
                            proTxHash: row.proTxHash,
                            label: row.label,
                            addedAt: row.addedAt,
                            snapshotJSON: row.snapshotJSON
                        ))
                    }
                }
                for removed in stale.values {
                    trackedMasternodeContext.delete(removed)
                }
                try trackedMasternodeContext.save()
                return true
            } catch {
                SDKLogger.event(
                    "persistence_tracked_masternodes_save_failed",
                    category: .persistence,
                    severity: .error,
                    fields: ["network": .publicText(String(describing: network))],
                    error: error
                )
                // A failed save leaves pending inserts/deletes registered on
                // the context. Discard them before returning failure so a
                // later load or successful mutation cannot expose/commit a
                // registry state Rust has already rolled back.
                trackedMasternodeContext.rollback()
                return false
            }
        }
    }

    /// Load every tracked-masternode row for `networkRaw` into
    /// Rust-readable C rows. The allocation is loaned to Rust and released
    /// by `loadTrackedMasternodesFree`.
    func loadTrackedMasternodes(
        networkRaw: UInt32
    ) -> (entries: UnsafePointer<TrackedMasternodeFFI>?, count: Int, errored: Bool) {
        onQueue {
            let rows: [PersistentTrackedMasternode]
            do {
                var descriptor = FetchDescriptor<PersistentTrackedMasternode>(
                    predicate: #Predicate { $0.networkRaw == networkRaw }
                )
                descriptor.sortBy = [
                    SortDescriptor(\.addedAt, order: .forward)
                ]
                rows = try trackedMasternodeContext.fetch(descriptor)
            } catch {
                SDKLogger.event(
                    "persistence_tracked_masternodes_load_failed",
                    category: .persistence,
                    severity: .error,
                    fields: ["network": .publicText(String(describing: network))],
                    error: error
                )
                return (nil, 0, true)
            }
            guard !rows.isEmpty else {
                return (nil, 0, false)
            }
            let allocation = TrackedMasternodeLoadAllocation()
            let buf = UnsafeMutablePointer<TrackedMasternodeFFI>.allocate(capacity: rows.count)
            allocation.entries = buf
            var written = 0
            for row in rows {
                // A proTxHash that is not 32 bytes has no usable identity —
                // skip the row (same convention as the shielded loaders)
                // rather than keying a phantom masternode on zeros.
                guard row.proTxHash.count == 32 else {
                    SDKLogger.event(
                        "persistence_tracked_masternode_row_skipped",
                        category: .persistence,
                        severity: .warning,
                        fields: [
                            "actual_length": .integer(Int64(row.proTxHash.count)),
                            "expected_length": .integer(32),
                            "network": .publicText(String(describing: network)),
                        ]
                    )
                    continue
                }
                var entry = TrackedMasternodeFFI()
                withUnsafeMutableBytes(of: &entry.pro_tx_hash) { dst in
                    row.proTxHash.withUnsafeBytes { src in
                        dst.copyMemory(from: src)
                    }
                }
                if let label = row.label, let dup = strdup(label) {
                    allocation.strings.append(dup)
                    entry.label = UnsafePointer(dup)
                }
                entry.added_at = row.addedAt
                if let dup = strdup(row.snapshotJSON) {
                    allocation.strings.append(dup)
                    entry.snapshot_json = UnsafePointer(dup)
                }
                buf[written] = entry
                written += 1
            }
            allocation.count = written
            guard written > 0 else {
                allocation.release()
                return (nil, 0, false)
            }
            trackedMasternodeLoadAllocations[UnsafeRawPointer(buf)] = allocation
            return (UnsafePointer(buf), written, false)
        }
    }

    /// Release a loan handed out by `loadTrackedMasternodes`.
    func loadTrackedMasternodesFree(entries: UnsafeRawPointer?) {
        onQueue {
            guard let entries = entries,
                  let allocation = trackedMasternodeLoadAllocations.removeValue(forKey: entries)
            else {
                return
            }
            allocation.release()
        }
    }

    /// Upsert one wallet's Rust-emitted accounting rows, keyed by
    /// `(walletId, txid)`. Always fired inside a round (a sync round, or the
    /// load-time backfill's own), so they stage with it and commit at
    /// `endChangeset`. Returns `false` to fail the round, like the other
    /// per-kind callbacks, including when a transaction row cannot be read:
    /// read as a miss, the backfill would record completion over a row it
    /// never wrote.
    func persistTransactionAccounting(
        walletId: Data,
        rows: UnsafePointer<TransactionAccountingFFI>?,
        count: UInt
    ) -> Bool {
        onQueue {
            switch roundWalletLookup(walletId: walletId, callback: "transaction_accounting") {
            case .failed: return false
            case .absent: return true
            case .found: break
            }
            guard count > 0, let rows else { return true }
            do {
                for i in 0..<Int(count) {
                    try autoreleasepool {
                        try upsertTransactionAccounting(walletId: walletId, row: rows[i])
                    }
                }
            } catch {
                SDKLogger.event(
                    "persistence_transaction_accounting_read_failed", category: .persistence,
                    severity: .error,
                    fields: ["wallet_reference": .reference(walletId)], error: error
                )
                return false
            }
            return true
        }
    }

    /// Record that Rust's accounting backfill has evaluated this wallet's
    /// history (`on_persist_core_history_accounted_fn`). Fired in the
    /// backfill's round after its rows, so both commit or neither does.
    func persistCoreHistoryAccounted(walletId: Data) -> Bool {
        onQueue {
            switch roundWalletLookup(walletId: walletId, callback: "core_history_accounted") {
            case .failed: return false
            case .absent: return true
            case .found(let wallet):
                wallet.transactionAccountingBackfilled = true
                return true
            }
        }
    }

    private func upsertTransactionAccounting(walletId: Data, row: TransactionAccountingFFI) throws {
        // Rust only accounts for transactions it also persisted; a row this
        // store lacks has nothing to attach to. A failed read throws.
        guard let transaction = try fetchTransactionRow(txid: hashData(row.txid), prefetching: [])
        else { return }
        let fee: UInt64? = row.has_fee ? row.fee : nil
        if let existing = transaction.accounting(for: walletId),
           existing.modelContext != nil, !existing.isDeleted {
            existing.netAmount = row.net_amount
            existing.direction = row.direction
            existing.fee = fee
            existing.lastUpdated = Date()
        } else {
            let accounting = PersistentTransactionAccounting(
                walletId: walletId,
                txid: transaction.txid,
                netAmount: row.net_amount,
                direction: row.direction,
                fee: fee,
                transaction: nil
            )
            backgroundContext.insert(accounting)
            transaction.walletAccounting.append(accounting)
        }
    }

    /// Rust's accounting-backfill read. `backfilled` once the wallet's
    /// marker is set (or the wallet row is gone): one indexed fetch, no
    /// history scan. Otherwise the wallet's stored transactions lacking its
    /// accounting row, gathered from the wallet's own relationships and
    /// `walletId`-indexed rows rather than the whole store. Rust fetches any
    /// funding transaction it needs itself, so a transaction missed here
    /// only stays without a row.
    func loadCoreHistoryForAccounting(
        walletId: Data
    ) -> (backfilled: Bool, rows: UnsafePointer<CoreHistoryTransactionFFI>?, count: Int, errored: Bool) {
        onQueue {
            // The writer can retain an inverse relationship to a rolled-back
            // insert. Only committed rows may suppress a backfill retry.
            let readContext = ModelContext(modelContainer)
            let unaccounted: [PersistentTransaction]
            do {
                let descriptor = FetchDescriptor<PersistentWallet>(
                    predicate: walletRecordPredicate(walletId: walletId)
                )
                guard let wallet = try modelFetcher.fetch(descriptor, in: readContext).first,
                      !wallet.transactionAccountingBackfilled else {
                    return (true, nil, 0, false)
                }
                unaccounted = try Self.walletTransactions(
                    wallet: wallet, in: readContext, modelFetcher: modelFetcher
                ).filter { $0.accounting(for: walletId) == nil }
            } catch {
                SDKLogger.event(
                    "persistence_core_history_load_failed", category: .persistence, severity: .error,
                    fields: ["wallet_reference": .reference(walletId)], error: error
                )
                return (false, nil, 0, true)
            }
            guard !unaccounted.isEmpty else { return (false, nil, 0, false) }
            let allocation = CoreHistoryLoadAllocation()
            let buf = UnsafeMutablePointer<CoreHistoryTransactionFFI>.allocate(capacity: unaccounted.count)
            allocation.entries = buf
            for (index, transaction) in unaccounted.enumerated() {
                let body = transaction.transactionData
                let bytes = UnsafeMutablePointer<UInt8>.allocate(capacity: max(body.count, 1))
                body.copyBytes(to: bytes, count: body.count)
                allocation.buffers.append(bytes)
                buf[index] = CoreHistoryTransactionFFI(
                    tx_bytes: UnsafePointer(bytes),
                    tx_bytes_len: UInt(body.count)
                )
            }
            coreHistoryLoadAllocations[UnsafeRawPointer(buf)] = allocation
            return (false, UnsafePointer(buf), unaccounted.count, false)
        }
    }

    /// Every stored transaction touching `wallet`, deduplicated by txid:
    /// its accounts' `involvedTransactions`, plus the creating and spending
    /// transactions of its TXOs and pending inputs. TXOs migrated with an
    /// empty `walletId` are matched through their account, like
    /// `walletOwnsTransaction`.
    static func walletTransactions(
        wallet: PersistentWallet, in context: ModelContext,
        modelFetcher: ModelFetching = LiveModelFetcher()
    ) throws -> [PersistentTransaction] {
        let walletId = wallet.walletId
        var byTxid: [Data: PersistentTransaction] = [:]
        func add(_ transaction: PersistentTransaction?) {
            guard let transaction else { return }
            byTxid[transaction.txid] = transaction
        }
        for account in wallet.accounts {
            account.involvedTransactions.forEach(add)
        }
        let emptyWalletId = Data()
        let ownTxos: [PersistentTxo] = try modelFetcher.fetch(
            FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.walletId == walletId }),
            in: context
        )
        let legacyTxos: [PersistentTxo] = try modelFetcher.fetch(
            FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.walletId == emptyWalletId }),
            in: context
        ).filter { Self.resolvedWalletId(of: $0) == walletId }
        for txo in ownTxos + legacyTxos {
            add(txo.transaction)
            add(txo.spendingTransaction)
        }
        let pendingInputs = try modelFetcher.fetch(
            FetchDescriptor<PersistentPendingInput>(predicate: #Predicate { $0.walletId == walletId }),
            in: context
        )
        pendingInputs.forEach { add($0.spendingTransaction) }
        return Array(byTxid.values)
    }

    /// Release a loan handed out by `loadCoreHistoryForAccounting`.
    func loadCoreHistoryForAccountingFree(rows: UnsafeRawPointer?) {
        onQueue {
            guard let rows,
                  let allocation = coreHistoryLoadAllocations.removeValue(forKey: rows) else { return }
            allocation.release()
        }
    }

    /// Outstanding tracked-masternode load allocations keyed by the
    /// entries pointer we handed to Rust.
    private var trackedMasternodeLoadAllocations:
        [UnsafeRawPointer: TrackedMasternodeLoadAllocation] = [:]

    /// Outstanding unaccounted-history loans handed to Rust for the
    /// accounting backfill, keyed by the rows pointer.
    private var coreHistoryLoadAllocations: [UnsafeRawPointer: CoreHistoryLoadAllocation] = [:]

    /// Loans Rust has not returned yet; zero between backfills.
    var outstandingCoreHistoryLoanCount: Int {
        onQueue { coreHistoryLoadAllocations.count }
    }

    /// Human-readable name for a persisted account, mirroring the
    /// top-level `AccountTypeTagFFI` discriminant plus — for tag 0
    /// (Standard) — the `StandardAccountTypeTagFFI` sub-discriminant.
    /// BIP44 vs BIP32 gets folded into the name so the UI can
    /// distinguish them without reading `standardTag` separately.
    private func accountTypeName(for tag: UInt8, standardTag: UInt8) -> String {
        switch tag {
        case 0:
            switch standardTag {
            case 0: return "BIP44 Account"
            case 1: return "BIP32 Account"
            default: return "Standard Account(\(standardTag))"
            }
        case 1: return "CoinJoin"
        case 2: return "Identity Registration"
        case 3: return "Identity Top-Up"
        case 4: return "Identity Top-Up (Unbound)"
        case 5: return "Identity Invitation"
        case 6: return "Asset Lock Address Top-Up"
        case 7: return "Asset Lock Shielded Address Top-Up"
        case 8: return "Provider Voting Keys"
        case 9: return "Provider Owner Keys"
        case 10: return "Provider Operator Keys"
        case 11: return "Provider Platform Node Keys"
        case 12: return "DashPay Receiving Funds"
        case 13: return "DashPay External Account"
        case 14: return "Platform Payment"
        case 15: return "Identity Auth (ECDSA)"
        case 16: return "Identity Auth (BLS)"
        default: return "Unknown(\(tag))"
        }
    }

    /// The key of the per-network `PersistentPlatformAddressesSyncState` row
    /// earlier versions kept: "platform-sync:<networkName>" zero-padded to
    /// 32 bytes.
    private func legacySyncStateKey(for network: Network) -> Data {
        let scopeString = "platform-sync:\(network.networkName)"
        var data = Data(scopeString.utf8.prefix(32))
        if data.count < 32 {
            data.append(Data(repeating: 0, count: 32 - data.count))
        }
        return data
    }

    /// Look up a transaction record for the asset-lock proof flow's
    /// persister fallback (Rust trait method
    /// `PlatformWalletPersistence::get_core_tx_record`).
    ///
    /// The Rust-side asset-lock proof flow needs the chain-lock
    /// height + block hash + timestamp to construct a
    /// `ChainAssetLockProof`. With upstream's
    /// `keep-finalized-transactions` Cargo feature OFF (the default),
    /// chain-locked records are evicted from the in-memory
    /// `transactions()` map, so the chain-lock metadata is no longer
    /// reachable through the wallet-info API. The persister received
    /// the record on the chain-lock-transition `store` call before
    /// eviction; this lookup walks the corresponding
    /// `PersistentTransaction` row.
    ///
    /// Returns the row's actual `context` discriminant alongside the
    /// block info (when applicable). The Rust side faithfully
    /// reconstructs the matching `TransactionContext` variant — no
    /// chain-lock filter here, so a row in any state may be
    /// returned. `blockHash` / `blockHeight` / `blockTimestamp` are
    /// only meaningful for `context` 2 (InBlock) and 3
    /// (InChainLockedBlock); the Rust side ignores those fields for
    /// 0 (Mempool) and 1 (InstantSend).
    ///
    /// Returns `nil` when no `PersistentTransaction` row exists for
    /// `txid`, when an in-block / chain-locked row is missing its
    /// `blockHash` (treated as miss rather than fabricating a zero
    /// hash that would round-trip back to Rust as a real block id),
    /// or when the row's `transactionData` is empty (the UTXO upsert
    /// path inserts a stub row with empty bytes until the transaction
    /// itself arrives, and Rust can't decode those). Throws when the fetch
    /// itself fails: that is not a miss, and Rust's accounting
    /// backfill must not read it as one.
    ///
    /// Wallets share the row, and its block is evidence only to one that has
    /// a part in it (see `context(of:for:)`). Any other wallet gets
    /// the body as unconfirmed: the accounting backfill reads the bodies of
    /// transactions the wallet has no part in.
    ///
    /// A row outside every block goes back as it is stored. Rust answers a
    /// locked record with a miss, and a finished asset lock would then hide its
    /// funding transaction from the sent-payment sweep for good.
    func coreTxRecord(
        walletId: Data,
        txid: Data
    ) throws -> (context: UInt32, blockHeight: UInt32, blockHash: Data, blockTimestamp: UInt32, transactionData: Data)? {
        try onQueue {
            let descriptor = FetchDescriptor<PersistentTransaction>(
                predicate: #Predicate { $0.txid == txid }
            )
            guard let row = try backgroundContext.fetch(descriptor).first else {
                return nil
            }
            // The Rust side decodes `transactionData` into a
            // `dashcore::Transaction`; an empty buffer (left over
            // from an orphaned stub row in the UTXO upsert path
            // whose real upsert never arrived) won't decode, so
            // treat it as miss.
            guard !row.transactionData.isEmpty else {
                return nil
            }
            let transactionData = row.transactionData
            let judged = Self.spendIsInBlock(row) ? try context(of: row, for: walletId) : nil
            guard let judged, judged.in_block else {
                // Mempool / InstantSend — block fields not meaningful;
                // the Rust side ignores them. Hand back zeroed
                // placeholders so the caller's tuple shape stays
                // uniform.
                return (
                    context: judged?.context ?? row.context,
                    blockHeight: 0,
                    blockHash: Data(count: 32),
                    blockTimestamp: 0,
                    transactionData: transactionData
                )
            }
            // Without a hash of 32 bytes the block cannot go back to Rust as one.
            guard let blockHash = row.blockHash, blockHash.count == 32 else {
                return nil
            }
            return (
                context: judged.context,
                blockHeight: row.blockHeight,
                blockHash: blockHash,
                blockTimestamp: row.blockTimestamp,
                transactionData: transactionData
            )
        }
    }

    /// What the shared `row` says to `walletId`. Rust judges the facts: a fork
    /// can have taken the row's block from this wallet while the row keeps it
    /// for another.
    private func context(
        of row: PersistentTransaction, for walletId: Data
    ) throws -> SharedTransactionContextFFI {
        let hasPart = Self.hasRecord(of: row, by: walletId)
        // A lock only ever settles what is not settled yet, so the lock table
        // is read for nothing else.
        let unlocked = platform_wallet_shared_transaction_context(row.context, hasPart, false, false)
        guard !unlocked.settled else { return unlocked }
        return try platform_wallet_shared_transaction_context(
            row.context, hasPart, Self.hasInstantLock(row), fundsFinalizedAssetLock(txid: row.txid)
        )
    }

    /// Whether what `row` spends is gone for good for `walletId`. A failed read
    /// answers yes, which keeps the coin spent.
    private func isSettled(_ row: PersistentTransaction, for walletId: Data) -> Bool {
        spentUnlessRead { try context(of: row, for: walletId).settled }
    }

    /// Whether a claim of `spender` counts for `walletId`'s coin when the coin
    /// arrives. `own`: the claim is this wallet's. A failed read answers yes, as
    /// in `isSettled`.
    private func claimCounts(
        of spender: PersistentTransaction, for walletId: Data, own: Bool
    ) -> Bool {
        let hasPart = Self.hasRecord(of: spender, by: walletId)
        return platform_wallet_shared_transaction_claim_counts(own, spender.context, hasPart, false, false)
            || spentUnlessRead {
                try platform_wallet_shared_transaction_claim_counts(
                    own, spender.context, hasPart, Self.hasInstantLock(spender),
                    fundsFinalizedAssetLock(txid: spender.txid)
                )
            }
    }

    private func spentUnlessRead(_ answer: () throws -> Bool) -> Bool {
        do {
            return try answer()
        } catch {
            NSLog(
                "[persistor:swift] PersistentAssetLock lookup failed; keeping the coin spent: %@",
                String(describing: error)
            )
            return true
        }
    }

    /// `AccountTypeTagFFI` discriminant for a watch-only DashPay external
    /// (contact) account. TXOs tracked under it are the *contact's* coins,
    /// mirrored locally so sends to the contact can be detected — they are
    /// not spendable by this wallet.
    static let dashpayExternalAccountTypeTag: UInt32 = 13

    /// `true` when `transaction` spends at least one input funded by one of
    /// this wallet's own spendable accounts.
    ///
    /// Pure row data: each entry in `transaction.inputs` is a `PersistentTxo`
    /// this transaction spent, carrying the owning wallet denorm and the
    /// account it was tracked under. A TXO tracked only by the watch-only
    /// DashPay external account does NOT count — those are the contact's
    /// coins, and counting them would tag a third party's transaction (the
    /// contact spending their own money) as wallet-funded. A TXO whose
    /// account link faulted to `nil` counts as owned: spendable-account rows
    /// always carry the link, so `nil` is a relationship-store anomaly and
    /// under-reporting would silently erase real sent history.
    /// `pendingInputs` are deliberately ignored: a spend of our own coins
    /// always has its funding TXO persisted (the wallet had to know the
    /// output to spend it), while a pending row proves nothing about
    /// ownership.
    static func walletFundedTransaction(
        walletId: Data,
        transaction: PersistentTransaction
    ) -> Bool {
        transaction.inputs.contains { txo in
            // Resolved, not raw: a legacy TXO with an empty denormalized
            // `walletId` is still our coin, and reading it as "not ours" turns
            // a real spend into an unfunded transaction — the sweep then skips
            // it and can still stamp the contact, losing the payment for the
            // process lifetime.
            Self.resolvedWalletId(of: txo) == walletId
                && txo.account.map { $0.accountType != dashpayExternalAccountTypeTag } ?? true
        }
    }

    /// Enumerate the persisted txids scoped to `walletId`, each paired with
    /// whether this wallet funded the transaction (see
    /// [`walletFundedTransaction`]).
    ///
    /// Scope is the union of wallet-owned TXOs (`outputs`, `inputs`,
    /// `pendingInputs`) and payload-only account involvement
    /// (`involvedAccounts`).
    /// Returns `errored: true` when the fetch itself failed, so the shim can
    /// report a non-zero status. Collapsing a database fault to an empty list
    /// would be indistinguishable from a wallet with no transactions, and the
    /// Rust side treats those two very differently.
    func walletCoreTxids(
        walletId: Data
    ) -> (txids: [(txid: Data, spendsWalletInput: Bool)], errored: Bool) {
        onQueue {
            let descriptor = FetchDescriptor<PersistentTransaction>()
            let rows: [PersistentTransaction]
            do {
                rows = try backgroundContext.fetch(descriptor)
            } catch {
                SDKLogger.event(
                    "persistence_core_txids_load_failed",
                    category: .persistence,
                    severity: .error,
                    fields: ["wallet_reference": .reference(walletId)],
                    error: error
                )
                return ([], true)
            }
            let txids = rows.compactMap { tx -> (txid: Data, spendsWalletInput: Bool)? in
                guard Self.walletOwnsTransaction(walletId: walletId, transaction: tx) else {
                    return nil
                }
                return (
                    txid: tx.txid,
                    spendsWalletInput: Self.walletFundedTransaction(
                        walletId: walletId,
                        transaction: tx
                    )
                )
            }
            return (txids, false)
        }
    }

    /// The network of the stored identity row with this id, or `nil`
    /// when no such row exists yet.
    private func identityNetwork(identityId: Data) throws -> Network? {
        let descriptor = FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == identityId }
        )
        return try modelFetcher.fetch(descriptor, in: backgroundContext).first?.network
    }

    /// Look up the network for a wallet id by reading the owning
    /// `PersistentWallet` row. Returns `nil` if the wallet row
    /// doesn't exist or its network hasn't been resolved yet.
    private func walletNetwork(walletId: Data) -> Network? {
        try? walletNetworkChecked(walletId: walletId)
    }

    /// Throwing core of `walletNetwork`, for the writes that would otherwise
    /// stamp a row with a guessed network after a read that failed.
    private func walletNetworkChecked(walletId: Data) throws -> Network? {
        // Scope to this handler's network when one is set so a mnemonic
        // that lives on multiple networks resolves to the row for THIS
        // manager's network — not an arbitrary sibling row that would
        // mis-stamp persisted sync state / identity / token writes and
        // feed the wrong coin type into key derivation. Falls back to
        // walletId-only when no network is set (legacy / no-container).
        let descriptor = FetchDescriptor<PersistentWallet>(
            predicate: walletRecordPredicate(walletId: walletId)
        )
        return try modelFetcher.fetch(descriptor, in: backgroundContext).first?.network
    }
}

/// Retains all heap allocations produced by a single
/// `loadWalletList` call. Released wholesale by `loadWalletListFree`.
/// Owned allocations behind one `loadTrackedMasternodes` answer: the
/// entries buffer plus every strdup'd label / snapshot string. Trivial C
/// structs — deallocate only.
private final class TrackedMasternodeLoadAllocation {
    var entries: UnsafeMutablePointer<TrackedMasternodeFFI>?
    var count: Int = 0
    var strings: [UnsafeMutablePointer<CChar>] = []

    func release() {
        for string in strings {
            free(string)
        }
        strings.removeAll()
        entries?.deallocate()
        entries = nil
        count = 0
    }
}

/// Owned allocations behind one `loadCoreHistoryForAccounting` answer: the
/// entries buffer plus each copied transaction body. Released by
/// `loadCoreHistoryForAccountingFree`.
private final class CoreHistoryLoadAllocation {
    var entries: UnsafeMutablePointer<CoreHistoryTransactionFFI>?
    var buffers: [UnsafeMutablePointer<UInt8>] = []

    func release() {
        for buffer in buffers {
            buffer.deallocate()
        }
        buffers.removeAll()
        entries?.deallocate()
        entries = nil
    }
}

private final class LoadAllocation {
    var entries: UnsafeMutablePointer<WalletRestoreEntryFFI>?
    /// Allocated capacity — equal to `restorable.count`. Used for
    /// `deallocate()` (which only requires "the original allocation
    /// size") and as the upper bound on `entriesInitialized`.
    var entriesCount: Int = 0
    /// How many of the `entriesCount` slots have actually been
    /// written via `entriesPtr[i] = entry`. Tracked separately from
    /// `entriesCount` because early-abort paths (account-tag
    /// overflow, UTXO marshalling failure) call `release()` after
    /// only `0..<i` slots have been initialized; calling
    /// `deinitialize(count: entriesCount)` over the full capacity
    /// would deinitialize uninitialized memory, which is UB by
    /// `UnsafeMutablePointer`'s contract. The fact that
    /// `WalletRestoreEntryFFI` and its siblings happen to import as
    /// trivial C structs means the no-op deinit doesn't crash today,
    /// but any future field that imports as a non-trivial Swift
    /// type would turn this into real UB.
    var entriesInitialized: Int = 0
    /// `AccountSpecFFI` arrays per wallet.
    var accountArrays: [(UnsafeMutablePointer<AccountSpecFFI>, Int)] = []
    /// `AddressBalanceEntryFFI` arrays per wallet.
    var addressBalanceArrays: [(UnsafeMutablePointer<AddressBalanceEntryFFI>, Int)] = []
    /// `IdentityRestoreEntryFFI` arrays per wallet.
    var identityArrays: [(UnsafeMutablePointer<IdentityRestoreEntryFFI>, Int)] = []
    /// Per-identity `IdentityKeyRestoreFFI` arrays. One entry per
    /// identity that has at least one persisted public key. The byte
    /// buffers each row's `data` pointer references live in
    /// `scalarBuffers` (same `UnsafeMutablePointer<UInt8>.allocate`
    /// shape as xpub bytes).
    var identityKeyArrays: [(UnsafeMutablePointer<IdentityKeyRestoreFFI>, Int)] = []
    /// Per-identity `ContactRequestFFI` arrays (DashPay contact
    /// restore — M3). Byte payloads live in `scalarBuffers`; the
    /// alias/note strings live in `cStringBuffers`. NOTE: these rows
    /// are load-allocation-owned — Rust's `free_contact_requests_ffi`
    /// must never run on them (it owns only persist-side rows).
    var contactArrays: [(UnsafeMutablePointer<ContactRequestFFI>, Int)] = []
    /// Per-identity `PaymentRestoreEntryFFI` arrays (DashPay payment
    /// restore — H1). The txid/memo strings live in `cStringBuffers`.
    var paymentArrays: [(UnsafeMutablePointer<PaymentRestoreEntryFFI>, Int)] = []
    /// Per-identity ignored-sender arrays (DashPay ignored-sender
    /// restore). Each row is a bare 32-byte sender id (`FFIByteTuple32`) —
    /// flat POD, no owned pointers, so nothing extra rides
    /// `scalarBuffers`/`cStringBuffers`.
    var ignoredSenderArrays: [(UnsafeMutablePointer<FFIByteTuple32>, Int)] = []
    /// Per-identity `ContactProfileRestoreEntryFFI` arrays (cached
    /// contact-profile restore, and the identity's own profile as an array
    /// of one). The four optional profile strings each
    /// row references live in `cStringBuffers`. NOTE: these rows are
    /// load-allocation-owned — Rust only reads them; it must never run a
    /// free over them.
    var contactProfileArrays:
        [(UnsafeMutablePointer<ContactProfileRestoreEntryFFI>, Int)] = []
    /// Byte buffers backing `root_xpub_bytes` and `account_xpub_bytes`.
    var scalarBuffers: [(UnsafeMutablePointer<UInt8>, Int)] = []
    /// `u32` buffers backing `ContactRequestFFI::accepted_accounts` (the
    /// DIP-15 rotated-account acceptances). Separate from `scalarBuffers`
    /// because the element type differs; freed by `deallocate()`.
    var u32Buffers: [(UnsafeMutablePointer<UInt32>, Int)] = []
    /// NUL-terminated c-string buffers carried by identity entries
    /// (`label`, dpns name labels, etc.). Allocated via plain
    /// `UnsafeMutablePointer<CChar>.allocate`, freed by `deallocate()`.
    var cStringBuffers: [(UnsafeMutablePointer<CChar>, Int)] = []
    /// `*const c_char` arrays referenced by `dpns_names` /
    /// `contested_dpns_names`. Each inner pointer points into
    /// `cStringBuffers`; releasing this array doesn't touch the
    /// underlying strings.
    var cStringPointerArrays: [(UnsafeMutablePointer<UnsafePointer<CChar>?>, Int)] = []
    /// Per-wallet `UtxoRestoreEntryFFI` arrays. The script bytes each
    /// row references live in `scalarBuffers`.
    var utxoArrays: [(UnsafeMutablePointer<UtxoRestoreEntryFFI>, Int)] = []
    /// Per-wallet `AssetLockEntryFFI` arrays. The transaction-bytes
    /// and proof-bytes buffers each row references live in
    /// `scalarBuffers`.
    var assetLockArrays: [(UnsafeMutablePointer<AssetLockEntryFFI>, Int)] = []
    /// Per-wallet `UnresolvedAssetLockTxRecordFFI` arrays — the funding
    /// tx records for asset locks at `statusRaw < 2` that the Rust
    /// load path re-inserts into the in-memory `transactions()` map
    /// so the next chain-lock event can cascade-promote them. The
    /// `tx_bytes` buffer each row references lives in `scalarBuffers`.
    var unresolvedAssetLockTxRecordArrays: [(UnsafeMutablePointer<UnresolvedAssetLockTxRecordFFI>, Int)] = []
    /// `UnconfirmedOutgoingTxRecordFFI` arrays, up to two per wallet: its
    /// sends and its other unconfirmed transactions. The `tx_bytes` each
    /// entry points at are staged on `scalarBuffers`, like the asset-lock
    /// records above.
    var unconfirmedTxRecordArrays: [(UnsafeMutablePointer<UnconfirmedOutgoingTxRecordFFI>, Int)] = []
    /// Per-wallet arrays of the coins that those transactions spend.
    var unconfirmedInputCoinArrays: [(UnsafeMutablePointer<UnconfirmedInputCoinFFI>, Int)] = []
    /// `DashPayBackfillCoveredContactFFI` arrays, one per wallet whose stored
    /// backfill record covers at least one receiving account.
    var dashpayBackfillCoveredArrays: [(UnsafeMutablePointer<DashPayBackfillCoveredContactFFI>, Int)] = []
    /// Per-wallet `ProviderSpecialTxRestoreEntryFFI` arrays — provider
    /// special txs re-staged so #876 retention keeps them resident after a
    /// restart. The `tx_bytes` buffer each row references lives in
    /// `scalarBuffers`.
    var providerSpecialTxRecordArrays: [(UnsafeMutablePointer<ProviderSpecialTxRestoreEntryFFI>, Int)] = []
    /// Per-wallet `AccountAddressPoolFFI` arrays, the persisted core
    /// address pools
    var coreAddressPoolArrays: [(UnsafeMutablePointer<AccountAddressPoolFFI>, Int)] = []
    /// Inner `CoreAddressEntryFFI` arrays, one per pool entry above.
    var coreAddressEntryArrays: [(UnsafeMutablePointer<CoreAddressEntryFFI>, Int)] = []

    func release() {
        if let entries = entries {
            // Deinitialize ONLY the slots that were actually written
            // (`entriesInitialized`), then deallocate the full
            // capacity (`entriesCount`). Per Swift's pointer
            // contract, `deinitialize(count:)` requires the region
            // to be initialized; `deallocate()` only requires the
            // pointer to match the original allocation.
            if entriesInitialized > 0 {
                entries.deinitialize(count: entriesInitialized)
            }
            entries.deallocate()
        }
        for (ptr, count) in accountArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in addressBalanceArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in identityArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in identityKeyArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in contactArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in paymentArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in ignoredSenderArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in contactProfileArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, _) in scalarBuffers {
            ptr.deallocate()
        }
        for (ptr, _) in u32Buffers {
            ptr.deallocate()
        }
        for (ptr, _) in cStringBuffers {
            ptr.deallocate()
        }
        for (ptr, _) in cStringPointerArrays {
            ptr.deallocate()
        }
        for (ptr, count) in utxoArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in assetLockArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in unresolvedAssetLockTxRecordArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in unconfirmedTxRecordArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in unconfirmedInputCoinArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in dashpayBackfillCoveredArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in providerSpecialTxRecordArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in coreAddressEntryArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
        for (ptr, count) in coreAddressPoolArrays {
            ptr.deinitialize(count: count)
            ptr.deallocate()
        }
    }
}

/// Allocation tracker for `loadShieldedNotes` — the entries
/// buffer plus per-row `note_data` byte buffers.
private final class ShieldedLoadAllocation {
    var entries: UnsafeMutablePointer<ShieldedNoteRestoreFFI>?
    var entriesCount: Int = 0
    var entriesInitialized: Int = 0
    /// Per-row `note_data` byte buffers; each entry's
    /// `note_data_ptr` references one of these.
    var scalarBuffers: [(UnsafeMutablePointer<UInt8>, Int)] = []

    func release() {
        if let entries = entries {
            if entriesInitialized > 0 {
                entries.deinitialize(count: entriesInitialized)
            }
            entries.deallocate()
        }
        for (ptr, _) in scalarBuffers {
            ptr.deallocate()
        }
    }
}

/// Allocation tracker for `loadShieldedOutgoingNotes` — the entries
/// buffer plus per-row `memo` byte buffers. Same shape as
/// `ShieldedLoadAllocation`; each entry's `memo_ptr` references one
/// of the `scalarBuffers`.
private final class ShieldedOutgoingNoteLoadAllocation {
    var entries: UnsafeMutablePointer<ShieldedOutgoingNoteRestoreFFI>?
    var entriesCount: Int = 0
    var entriesInitialized: Int = 0
    /// Per-row `memo` byte buffers; each entry's `memo_ptr`
    /// references one of these.
    var scalarBuffers: [(UnsafeMutablePointer<UInt8>, Int)] = []

    func release() {
        if let entries = entries {
            if entriesInitialized > 0 {
                entries.deinitialize(count: entriesInitialized)
            }
            entries.deallocate()
        }
        for (ptr, _) in scalarBuffers {
            ptr.deallocate()
        }
    }
}

/// Allocation tracker for `loadShieldedSyncStates`. No nested
/// buffers — every field is plain-data — so this is just the
/// entries buffer.
private final class ShieldedSyncStateLoadAllocation {
    var entries: UnsafeMutablePointer<ShieldedSubwalletSyncStateFFI>?
    var entriesCount: Int = 0
    var entriesInitialized: Int = 0

    func release() {
        if let entries = entries {
            if entriesInitialized > 0 {
                entries.deinitialize(count: entriesInitialized)
            }
            entries.deallocate()
        }
    }
}

/// Allocation tracker for `loadShieldedViewingKeys` — a flat entries
/// buffer with no per-row pointer fields (the FVK is a fixed 96-byte
/// inline array), so the same shape as
/// `ShieldedSyncStateLoadAllocation`.
private final class ShieldedViewingKeyLoadAllocation {
    var entries: UnsafeMutablePointer<ShieldedViewingKeyRestoreFFI>?
    var entriesCount: Int = 0
    var entriesInitialized: Int = 0

    func release() {
        if let entries = entries {
            if entriesInitialized > 0 {
                entries.deinitialize(count: entriesInitialized)
            }
            entries.deallocate()
        }
    }
}

/// Allocation tracker for `loadShieldedActivity` — the entries buffer
/// plus per-row byte buffers for the four pointer-backed fields
/// (counterparty / memo / note-cmx array / spent-nullifier array). Each
/// entry's `*_ptr` references one of `scalarBuffers`.
private final class ShieldedActivityLoadAllocation {
    var entries: UnsafeMutablePointer<ShieldedActivityRestoreFFI>?
    var entriesCount: Int = 0
    var entriesInitialized: Int = 0
    var scalarBuffers: [(UnsafeMutablePointer<UInt8>, Int)] = []

    func release() {
        if let entries = entries {
            if entriesInitialized > 0 {
                entries.deinitialize(count: entriesInitialized)
            }
            entries.deallocate()
        }
        for (ptr, _) in scalarBuffers {
            ptr.deallocate()
        }
    }
}

/// Copy bytes from `src` into a fixed-size C-tuple field. Swift
/// imports `u8[N]` as an N-tuple — identical memory layout, so
/// `withUnsafeMutableBytes` gives us a contiguous write window of
/// exactly N bytes.
@inline(__always)
private func copyBytes<T>(_ src: Data, into dst: inout T) {
    withUnsafeMutableBytes(of: &dst) { raw in
        let bytes = raw.bindMemory(to: UInt8.self)
        let len = min(src.count, raw.count)
        src.copyBytes(to: bytes, count: len)
    }
}

/// The stored form of a DashPay backfill record's cover set
/// (`PersistentWallet.dashpayBackfillCovered`). Written field by field, so
/// what is on disk does not depend on the C struct's memory layout.
enum DashPayBackfillCoverSet {
    /// Two 32-byte identity ids and two `UInt32`s.
    static let entrySize = 72

    static func encode(_ entries: UnsafeBufferPointer<DashPayBackfillCoveredContactFFI>) -> Data {
        var data = Data(capacity: entries.count * entrySize)
        for entry in entries {
            data.append(hashData(entry.owner_identity_id))
            data.append(hashData(entry.contact_identity_id))
            for value in [entry.account_index, entry.covered_from] {
                Swift.withUnsafeBytes(of: value.littleEndian) { data.append(contentsOf: $0) }
            }
        }
        return data
    }

    /// The entries in stored order, or `nil` when `data` is not a whole
    /// number of them.
    static func decode(_ data: Data) -> [DashPayBackfillCoveredContactFFI]? {
        guard data.count.isMultiple(of: entrySize) else { return nil }
        return data.withUnsafeBytes { raw in
            stride(from: 0, to: raw.count, by: entrySize).map { start in
                var entry = DashPayBackfillCoveredContactFFI()
                copyBytes(Data(raw[start..<start + 32]), into: &entry.owner_identity_id)
                copyBytes(Data(raw[start + 32..<start + 64]), into: &entry.contact_identity_id)
                entry.account_index = UInt32(
                    littleEndian: raw.loadUnaligned(fromByteOffset: start + 64, as: UInt32.self))
                entry.covered_from = UInt32(
                    littleEndian: raw.loadUnaligned(fromByteOffset: start + 68, as: UInt32.self))
                return entry
            }
        }
    }
}

// MARK: - C Callbacks

private func persistAddressBalancesCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    entriesPtr: UnsafePointer<AddressBalanceEntryFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr,
          let entriesPtr = entriesPtr,
          count > 0 else {
        return 0
    }

    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    let walletId = Data(bytes: walletIdPtr, count: 32)

    var entries: [(UInt8, Data, UInt64, UInt32, UInt32, UInt32, UInt64)] = []
    entries.reserveCapacity(Int(count))

    for i in 0..<Int(count) {
        let entry = entriesPtr[i]
        let hashData = withUnsafeBytes(of: entry.address.hash) { Data($0) }
        entries.append((
            entry.address.address_type,
            hashData,
            entry.balance,
            entry.nonce,
            entry.account_index,
            entry.address_index,
            entry.as_of_height
        ))
    }

    do {
        try handler.persistAddressBalances(walletId: walletId, entries: entries)
        return 0
    } catch {
        return -1
    }
}

private func persistWalletChangesetCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    changesetPtr: UnsafePointer<WalletChangeSetFFI>?
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr,
          let changesetPtr = changesetPtr else {
        return 0
    }

    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    let walletId = Data(bytes: walletIdPtr, count: 32)
    // Non-zero fails the round: `endChangeset(success: false)` rolls the
    // staged writes back and Rust keeps its in-memory state instead of
    // treating a partly-applied changeset as durable.
    return handler.persistWalletChangeset(walletId: walletId, changeset: changesetPtr) ? 0 : 1
}

/// C shim for the extension's `on_persist_wallet_changeset_sweeps_fn` —
/// the round's sweep batches, fired right after the changeset callback
/// above within the same begin/end bracket. Same non-zero-fails-the-round
/// contract: a removal Rust believes durable but that never landed would
/// replay the dead row at the next load.
private func persistWalletChangesetSweepsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    sweepsPtr: UnsafePointer<SweepBatchFFI>?,
    sweepsCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }

    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    let walletId = Data(bytes: walletIdPtr, count: 32)
    return handler.persistWalletChangesetSweeps(
        walletId: walletId,
        sweeps: sweepsPtr,
        count: sweepsCount
    ) ? 0 : 1
}

/// C shim for the extension's
/// `on_persist_wallet_changeset_chain_lock_height_fn` — the round's
/// NUMERIC chainlock height, fired inside the same begin/end bracket
/// after the changeset callback whenever the round advanced the chainlock
/// watermark. Same non-zero-fails-the-round contract as its siblings.
private func persistWalletChangesetChainLockHeightCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    chainLockHeight: UInt32
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }

    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    let walletId = Data(bytes: walletIdPtr, count: 32)
    return handler.persistWalletChangesetChainLockHeight(
        walletId: walletId,
        height: chainLockHeight
    ) ? 0 : 1
}

/// C shim for the extension's `on_persist_wallet_dashpay_backfill_fn`. Copies
/// the cover set before calling the handler, so Rust can drop its array on
/// return. A non-zero return fails the round, and with it the lowered cursor
/// the record vouches for.
private func persistWalletDashPayBackfillCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    floor: UInt32, rewoundFrom: UInt32,
    covered: UnsafePointer<DashPayBackfillCoveredContactFFI>?, coveredCount: UInt
) -> Int32 {
    guard let context, let walletId else { return -1 }
    guard coveredCount == 0 || covered != nil else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        try handler.persistWalletDashPayBackfill(
            walletId: Data(bytes: walletId, count: 32), floor: floor, rewoundFrom: rewoundFrom,
            covered: DashPayBackfillCoverSet.encode(
                UnsafeBufferPointer(start: covered, count: Int(coveredCount))))
        return 0
    } catch { return -1 }
}

/// C shim for the extension's
/// `on_persist_wallet_changeset_utxo_verdicts_fn` — the engine's credit
/// verdicts for the round, fired inside the same begin/end bracket BEFORE
/// the changeset callback so `upsertUtxo` can consult them while it
/// materialises the round's UTXO rows. Same non-zero-fails-the-round
/// contract as its siblings: a verdict dropped here would leave a phantom
/// coin the store hands back to the engine at the next load.
private func persistWalletChangesetUtxoVerdictsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    verdictsPtr: UnsafePointer<UtxoCreditVerdictFFI>?,
    verdictsCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }

    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    let walletId = Data(bytes: walletIdPtr, count: 32)
    return handler.persistWalletChangesetUtxoVerdicts(
        walletId: walletId,
        verdicts: verdictsPtr,
        count: verdictsCount
    ) ? 0 : 1
}

/// C shim for `on_changeset_begin_fn`. Forwards to
/// `PlatformWalletPersistenceHandler.beginChangeset` so the handler
/// can prep any wallet-scope batching it needs for the round.
private func changesetBeginCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    handler.beginChangeset(walletId: walletId)
    return 0
}

/// C shim for `on_changeset_end_fn`. Forwards to
/// `PlatformWalletPersistenceHandler.endChangeset(walletId:success:)`,
/// which does the single `save()` (or `rollback()`) that commits all
/// per-kind writes accumulated during the round.
private func changesetEndCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    success: Bool
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    // Forward the commit outcome: a failed save returns non-zero so Rust's
    // `store()` reports a persistence failure (it would otherwise treat the
    // round as durably committed and clear its pending state). A rollback
    // (`success == false`) always completes, so it answers `0`: Rust then
    // reports the round by the failing callback's own classification.
    let committed = handler.endChangeset(walletId: walletId, success: success)
    return committed || !success ? 0 : 1
}

private func persistSyncStateCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    syncHeight: UInt64,
    syncTimestamp: UInt64,
    lastKnownRecentBlock: UInt64
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }

    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()

    let walletId = Data(bytes: walletIdPtr, count: 32)
    do {
        try handler.persistSyncState(
            walletId: walletId,
            syncHeight: syncHeight,
            syncTimestamp: syncTimestamp,
            lastKnownRecentBlock: lastKnownRecentBlock
        )
        return 0
    } catch {
        return -1
    }
}

/// C shim for `on_persist_account_registrations_fn`. Walks the
/// Rust-owned `[AccountSpecFFI]` slice and writes one
/// `PersistentAccount` row per entry. Replaces the legacy
/// per-entry `on_persist_account_fn` — same shape per row, but
/// the round arrives as a single batched callback so the whole
/// registration round flushes through one `store(...)` cycle on
/// the Rust side.
private func persistAccountRegistrationsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    specsPtr: UnsafePointer<AccountSpecFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    do {
        if count > 0, let specsPtr = specsPtr {
            for i in 0..<Int(count) {
                try handler.persistAccount(walletId: walletId, spec: specsPtr[i])
            }
        }
        return 0
    } catch {
        return -1
    }
}

private func loadWalletListCallback(
    context: UnsafeMutableRawPointer?,
    outEntries: UnsafeMutablePointer<UnsafePointer<WalletRestoreEntryFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context = context,
          let outEntries = outEntries,
          let outCount = outCount else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let (entries, count, errored) = handler.loadWalletList()
    outEntries.pointee = entries
    outCount.pointee = UInt(count)
    // Surface SwiftData fetch failures as a non-zero callback return so
    // the Rust loader aborts instead of silently degrading to an empty
    // restore (which previously masked database faults as
    // "successful 0-balance restore").
    return errored ? 1 : 0
}

private func loadWalletListFreeCallback(
    context: UnsafeMutableRawPointer?,
    entries: UnsafePointer<WalletRestoreEntryFFI>?,
    _ count: UInt
) {
    guard let context = context else { return }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    handler.loadWalletListFree(entries: entries.map(UnsafeRawPointer.init))
}

/// Map the `network` C string Rust passes to the tracked-masternode
/// persistence callbacks onto `Network.rawValue`. Unknown names return
/// `nil` and the callback reports failure rather than filing rows under
/// the wrong network.
private func networkRawFromCString(_ ptr: UnsafePointer<CChar>?) -> UInt32? {
    guard let ptr = ptr else { return nil }
    switch String(cString: ptr) {
    case "mainnet": return Network.mainnet.rawValue
    case "testnet": return Network.testnet.rawValue
    case "devnet": return Network.devnet.rawValue
    case "regtest": return Network.regtest.rawValue
    default: return nil
    }
}

/// C shim for `on_persist_tracked_masternodes_fn`. Deep-copies every row
/// (label + snapshot strings included) before invoking the handler, so
/// Rust can drop its allocations the moment we return.
private func persistTrackedMasternodesCallback(
    context: UnsafeMutableRawPointer?,
    networkPtr: UnsafePointer<CChar>?,
    rowsPtr: UnsafePointer<TrackedMasternodeFFI>?,
    rowsCount: UInt
) -> Int32 {
    guard let context = context,
          let networkRaw = networkRawFromCString(networkPtr) else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    var rows: [PlatformWalletPersistenceHandler.TrackedMasternodeRow] = []
    if rowsCount > 0, let rowsPtr = rowsPtr {
        rows.reserveCapacity(Int(rowsCount))
        for i in 0..<Int(rowsCount) {
            var entry = rowsPtr[i]
            rows.append(.init(
                proTxHash: withUnsafeBytes(of: &entry.pro_tx_hash) { Data($0) },
                label: entry.label.map { String(cString: $0) },
                addedAt: entry.added_at,
                snapshotJSON: entry.snapshot_json.map { String(cString: $0) } ?? "{}"
            ))
        }
    }
    return handler.persistTrackedMasternodes(networkRaw: networkRaw, rows: rows) ? 0 : 1
}

/// C shim for `on_load_tracked_masternodes_fn`. Hands Rust a loaned
/// array released by the free shim below.
private func loadTrackedMasternodesCallback(
    context: UnsafeMutableRawPointer?,
    networkPtr: UnsafePointer<CChar>?,
    outRows: UnsafeMutablePointer<UnsafePointer<TrackedMasternodeFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context = context,
          let outRows = outRows,
          let outCount = outCount else {
        return 1
    }
    outRows.pointee = nil
    outCount.pointee = 0
    guard let networkRaw = networkRawFromCString(networkPtr) else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let (entries, count, errored) = handler.loadTrackedMasternodes(networkRaw: networkRaw)
    outRows.pointee = entries
    outCount.pointee = UInt(count)
    return errored ? 1 : 0
}

/// C shim for `on_load_tracked_masternodes_free_fn`.
private func loadTrackedMasternodesFreeCallback(
    context: UnsafeMutableRawPointer?,
    rows: UnsafePointer<TrackedMasternodeFFI>?,
    _ count: UInt
) {
    guard let context = context else { return }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    handler.loadTrackedMasternodesFree(entries: rows.map(UnsafeRawPointer.init))
}

/// C shim for `on_persist_account_address_pools_fn`. Walks the
/// Rust-owned `[AccountAddressPoolFFI]` slice and dispatches one
/// `persistAccountAddresses` call per pool. Replaces the legacy
/// per-pool `on_persist_account_addresses_fn` — same row shape
/// but batched into a single round so the whole registration
/// flushes through one Rust-side `store(...)` cycle.
private func persistAccountAddressPoolsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    poolsPtr: UnsafePointer<AccountAddressPoolFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    guard count > 0, let poolsPtr = poolsPtr else {
        return 0
    }

    var allOk = true
    for i in 0..<Int(count) {
        let pool = poolsPtr[i]
        let spec = pool.account
        var userIdentityId = Data(count: 32)
        withUnsafeBytes(of: spec.user_identity_id) { src in
            userIdentityId.withUnsafeMutableBytes { dst in dst.copyMemory(from: src) }
        }
        var friendIdentityId = Data(count: 32)
        withUnsafeBytes(of: spec.friend_identity_id) { src in
            friendIdentityId.withUnsafeMutableBytes { dst in dst.copyMemory(from: src) }
        }
        let key = PlatformWalletPersistenceHandler.AccountLookupKey(
            typeTag: UInt32(spec.type_tag),
            index: spec.index,
            standardTag: spec.standard_tag,
            registrationIndex: spec.registration_index,
            keyClass: spec.key_class,
            userIdentityId: userIdentityId,
            friendIdentityId: friendIdentityId
        )

        // Copy every C-string into a Swift String before leaving the
        // callback — Rust owns the underlying storage only for this window.
        var snapshots: [PlatformWalletPersistenceHandler.CoreAddressEntrySnapshot] = []
        snapshots.reserveCapacity(Int(pool.addresses_count))
        if pool.addresses_count > 0, let addressesPtr = pool.addresses_ptr {
            for j in 0..<Int(pool.addresses_count) {
                let entry = addressesPtr[j]
                let address = entry.address_base58.map { String(cString: $0) } ?? ""
                let derivationPath = entry.derivation_path.map { String(cString: $0) } ?? ""
                // Copy exactly `public_key_len` leading bytes out of the
                // 48-byte slot; `key_type_tag` records the curve. Pure
                // marshalling — the Rust side already validated the pair.
                let keyLen = Int(entry.public_key_len)
                let publicKey = keyLen > 0
                    ? withUnsafeBytes(of: entry.public_key) { Data($0.prefix(keyLen)) }
                    : Data()
                if address.isEmpty { continue }
                snapshots.append(.init(
                    address: address,
                    publicKey: publicKey,
                    keyType: entry.key_type_tag,
                    poolTypeTag: entry.pool_type_tag,
                    addressIndex: entry.address_index,
                    isUsed: entry.is_used,
                    derivationPath: derivationPath
                ))
            }
        }

        // Accumulate across ALL pools (do not early-return) so every pool is
        // persisted; then signal failure iff any pool's persist failed. Only an
        // `IdentityInvitation` pool, or the pool of an account the round reset,
        // ever returns false (see persistAccountAddresses), so ordinary
        // address-sync pools never wedge the round.
        if !handler.persistAccountAddresses(walletId: walletId, accountKey: key, entries: snapshots) {
            allOk = false
        }
    }

    return allOk ? 0 : 1
}

/// C shim for `on_persist_identities_fn`. Copies every
/// `IdentityEntryFFI` into an owned `IdentityEntrySnapshot` before
/// invoking the handler so the Rust-side free-loop can release
/// heap allocations the moment this closure returns.
///
/// Typed pointers arrive as `UnsafeRawPointer?` because
/// `@convention(c)` can't carry non-`@objc`-bridgeable typed Swift
/// pointers — we cast to the real layout via `assumingMemoryBound`
/// here on the Swift side. The Rust `#[repr(C)]` definitions match
/// the Swift struct layout byte-for-byte so the cast is sound.
private func persistIdentitiesCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    upsertsPtr: UnsafePointer<IdentityEntryFFI>?,
    upsertsCount: UInt,
    removedPtr: UnsafePointer<FFIByteTuple32>?,
    removedCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var upserts: [PlatformWalletPersistenceHandler.IdentityEntrySnapshot] = []
    if upsertsCount > 0, let upsertsPtr = upsertsPtr {
        upserts.reserveCapacity(Int(upsertsCount))
        for i in 0..<Int(upsertsCount) {
            let e = upsertsPtr[i]
            let identityId = dataFromTuple32(e.identity_id)
            let walletIdField: Data? = e.wallet_id_is_some ? dataFromTuple32(e.wallet_id) : nil
            let identityIndexField: UInt32? = e.identity_index_is_some ? e.identity_index : nil

            // Walk the parallel DPNS arrays into Swift-owned
            // `(label, acquired_at)` tuples. Inner null pointers
            // (interior NUL labels — unreachable in practice) are
            // skipped without dropping the timestamp slot count, so
            // we keep iteration index-aligned. The Rust-side
            // `free_identity_entry_ffi` releases the C strings + the
            // outer arrays after this callback returns.
            var dpnsNames: [(label: String, acquiredAt: UInt64)] = []
            let dpnsCount = Int(e.dpns_names_count)
            if dpnsCount > 0,
               let labelsPtr = e.dpns_names,
               let acquiredPtr = e.dpns_names_acquired_at {
                dpnsNames.reserveCapacity(dpnsCount)
                for j in 0..<dpnsCount {
                    let labelPtr = labelsPtr[j]
                    let acquiredAt = acquiredPtr[j]
                    if let labelPtr = labelPtr {
                        let label = String(cString: labelPtr)
                        dpnsNames.append((label: label, acquiredAt: acquiredAt))
                    }
                }
            }

            // Walk the optional DashPay profile block. The
            // `dashpay_profile_present` bit is the single source of
            // truth: `false` means "no update for this flush" (a removal
            // is `dashpay_profile_removed`), so
            // we carry `dashpayProfile == nil` through to the
            // handler. When the bit is set, every `*_present`
            // sub-flag is checked individually because zero-valued
            // payloads (empty strings, all-zero hashes /
            // fingerprints) are valid contract values and the FFI
            // would otherwise alias them to "absent".
            let dashpayProfile: PlatformWalletPersistenceHandler.DashpayProfileSnapshot?
            if e.dashpay_profile_present {
                let avatarHash: Data? = e.dashpay_profile_avatar_hash_present
                    ? hashData(e.dashpay_profile_avatar_hash)
                    : nil
                let avatarFingerprint: Data? = e.dashpay_profile_avatar_fingerprint_present
                    ? Swift.withUnsafeBytes(of: e.dashpay_profile_avatar_fingerprint) {
                        Data($0)
                    }
                    : nil
                dashpayProfile = PlatformWalletPersistenceHandler.DashpayProfileSnapshot(
                    displayName: e.dashpay_profile_display_name.map { String(cString: $0) },
                    bio: e.dashpay_profile_bio.map { String(cString: $0) },
                    publicMessage: e.dashpay_profile_public_message.map { String(cString: $0) },
                    avatarUrl: e.dashpay_profile_avatar_url.map { String(cString: $0) },
                    avatarHash: avatarHash,
                    avatarFingerprint: avatarFingerprint,
                    corePaymentAddress: e.dashpay_profile_core_payment_address_present ? Swift.withUnsafeBytes(of: e.dashpay_profile_core_payment_address) { Data($0) } : nil,
                    platformPaymentAddress: e.dashpay_profile_platform_payment_address_present
                        ? platformPaymentAddressData(
                            e.dashpay_profile_platform_payment_address,
                            len: e.dashpay_profile_platform_payment_address_len)
                        : nil,
                    shieldedAddress: e.dashpay_profile_shielded_address_present ? Swift.withUnsafeBytes(of: e.dashpay_profile_shielded_address) { Data($0) } : nil
                )
            } else {
                dashpayProfile = nil
            }

            // Walk the cached contact-profile rows into owned snapshots.
            // Rust projects a row per cached contact — present
            // profiles and `is_present == false` tombstones for
            // confirmed-absent ones. Each `*_present` sub-flag is checked
            // individually because zero-valued payloads (empty strings,
            // all-zero hashes / fingerprints) are valid contract values.
            // The Rust-side `free_identity_entry_ffi` releases the row
            // array + every C string after this callback returns.
            var contactProfiles:
                [PlatformWalletPersistenceHandler.ContactProfileSnapshot] = []
            let contactProfilesCount = Int(e.contact_profiles_count)
            if contactProfilesCount > 0, let rowsPtr = e.contact_profiles {
                contactProfiles.reserveCapacity(contactProfilesCount)
                for j in 0..<contactProfilesCount {
                    let row = rowsPtr[j]
                    let avatarHash: Data? = row.avatar_hash_present
                        ? hashData(row.avatar_hash)
                        : nil
                    let avatarFingerprint: Data? = row.avatar_fingerprint_present
                        ? Swift.withUnsafeBytes(of: row.avatar_fingerprint) { Data($0) }
                        : nil
                    contactProfiles.append(
                        .init(
                            contactIdentityId: dataFromTuple32(row.contact_id),
                            isPresent: row.is_present,
                            displayName: row.display_name.map { String(cString: $0) },
                            bio: row.bio.map { String(cString: $0) },
                            publicMessage: row.public_message.map { String(cString: $0) },
                            avatarUrl: row.avatar_url.map { String(cString: $0) },
                            avatarHash: avatarHash,
                            avatarFingerprint: avatarFingerprint,
                            corePaymentAddress: row.core_payment_address_present ? Swift.withUnsafeBytes(of: row.core_payment_address) { Data($0) } : nil,
                            platformPaymentAddress: row.platform_payment_address_present
                                ? platformPaymentAddressData(
                                    row.platform_payment_address,
                                    len: row.platform_payment_address_len)
                                : nil,
                            shieldedAddress: row.shielded_address_present ? Swift.withUnsafeBytes(of: row.shielded_address) { Data($0) } : nil,
                            checkedAtMs: row.checked_at_ms
                        )
                    )
                }
            }

            upserts.append(.init(
                identityId: identityId,
                balance: e.balance,
                revision: e.revision,
                identityIndex: identityIndexField,
                // Label is no longer carried over the FFI — Swift
                // owns `PersistentIdentity.alias` directly.
                label: nil,
                status: e.status,
                walletId: walletIdField,
                dpnsNames: dpnsNames,
                dashpayProfile: dashpayProfile,
                contactProfiles: contactProfiles,
                dashpayProfileRemoved: e.dashpay_profile_removed
            ))
        }
    }

    var removed: [Data] = []
    if removedCount > 0, let removedPtr = removedPtr {
        removed.reserveCapacity(Int(removedCount))
        for i in 0..<Int(removedCount) {
            removed.append(dataFromTuple32(removedPtr[i]))
        }
    }

    let success = handler.persistIdentities(
        walletId: walletId,
        upserts: upserts,
        removed: removed
    )
    return success ? 0 : 1
}

/// C shim for `on_persist_identity_keys_fn`. Same snapshot + cast
/// pattern as the identities callback.
private func persistIdentityKeysCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    upsertsPtr: UnsafePointer<IdentityKeyEntryFFI>?,
    upsertsCount: UInt,
    removedPtr: UnsafePointer<IdentityKeyRemovalFFI>?,
    removedCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var upserts: [PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot] = []
    if upsertsCount > 0, let upsertsPtr = upsertsPtr {
        upserts.reserveCapacity(Int(upsertsCount))
        for i in 0..<Int(upsertsCount) {
            let e = upsertsPtr[i]
            let identityId = dataFromTuple32(e.identity_id)
            let pubKey: Data
            if let ptr = e.public_key_data_ptr, e.public_key_data_len > 0 {
                pubKey = Data(bytes: ptr, count: Int(e.public_key_data_len))
            } else {
                pubKey = Data()
            }
            let walletId: Data? = e.wallet_id_is_some ? dataFromTuple32(e.wallet_id) : nil
            let indices: (identityIndex: UInt32, keyIndex: UInt32)? =
                e.derivation_indices_is_some
                    ? (e.identity_index, e.key_index)
                    : nil

            // Project the contract-bounds trio (kind / id / doc-
            // type C-string) into the Swift enum. Mirrors the Rust
            // `IdentityKeyEntryFFI::from_entry` encoding — kinds:
            //   0 → no bounds
            //   1 → SingleContract { id }
            //   2 → SingleContractDocumentType { id, doc_type_name }
            //   3 → ContractGroup { id } (id is a group id, doc-type
            //       pointer is always null)
            // The doc-type C-string for kind=2 is owned by Rust and
            // freed via `free_identity_key_entry_ffi` after this
            // callback returns, so we copy it into a Swift String
            // here. A null doc-type pointer with kind=2 is a
            // serialization edge case (interior NUL); treat it as
            // no-bounds rather than constructing a partial variant.
            let bounds: ManagedPlatformWallet.ContractBounds?
            switch e.contract_bounds_kind {
            case 1:
                bounds = .singleContract(id: dataFromTuple32(e.contract_bounds_id))
            case 2:
                if let docPtr = e.contract_bounds_document_type {
                    bounds = .singleContractDocumentType(
                        id: dataFromTuple32(e.contract_bounds_id),
                        documentTypeName: String(cString: docPtr)
                    )
                } else {
                    bounds = nil
                }
            case 3:
                bounds = .contractGroup(id: dataFromTuple32(e.contract_bounds_id))
            default:
                bounds = nil
            }

            upserts.append(.init(
                identityId: identityId,
                keyId: e.key_id,
                purpose: e.purpose,
                securityLevel: e.security_level,
                keyType: e.key_type,
                readOnly: e.read_only,
                disabledAt: e.disabled_at_is_some ? e.disabled_at : nil,
                totalBudget: e.total_budget_is_some ? e.total_budget : nil,
                expiresAt: e.expires_at_is_some ? e.expires_at : nil,
                publicKeyData: pubKey,
                publicKeyHash: dataFromTuple20(e.public_key_hash),
                walletId: walletId,
                derivationIndices: indices,
                contractBounds: bounds
            ))
        }
    }

    var removed: [(identityId: Data, keyId: UInt32)] = []
    if removedCount > 0, let removedPtr = removedPtr {
        removed.reserveCapacity(Int(removedCount))
        for i in 0..<Int(removedCount) {
            let r = removedPtr[i]
            removed.append((identityId: dataFromTuple32(r.identity_id), keyId: r.key_id))
        }
    }

    // A key row that cannot be looked up fails the round rather than
    // acknowledging it without the row (see `persistIdentityKeys`).
    do {
        try handler.persistIdentityKeys(walletId: walletId, upserts: upserts, removed: removed)
        return 0
    } catch {
        return -1
    }
}

/// C shim for `on_persist_token_balances_fn`. Same snapshot + cast
/// pattern as the identities callback — copies every
/// `TokenBalanceUpsertFFI` / `TokenBalanceRemovalFFI` into an owned
/// Swift snapshot before invoking the handler so the callback can
/// return immediately even if the receiver dispatches asynchronously.
private func persistTokenBalancesCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    upsertsPtr: UnsafePointer<TokenBalanceUpsertFFI>?,
    upsertsCount: UInt,
    removedPtr: UnsafePointer<TokenBalanceRemovalFFI>?,
    removedCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var upserts: [PlatformWalletPersistenceHandler.TokenBalanceUpsertSnapshot] = []
    if upsertsCount > 0, let upsertsPtr = upsertsPtr {
        upserts.reserveCapacity(Int(upsertsCount))
        for i in 0..<Int(upsertsCount) {
            let e = upsertsPtr[i]
            upserts.append(.init(
                identityId: dataFromTuple32(e.identity_id),
                tokenId: dataFromTuple32(e.token_id),
                balance: e.balance
            ))
        }
    }

    var removals: [PlatformWalletPersistenceHandler.TokenBalanceRemovalSnapshot] = []
    if removedCount > 0, let removedPtr = removedPtr {
        removals.reserveCapacity(Int(removedCount))
        for i in 0..<Int(removedCount) {
            let r = removedPtr[i]
            removals.append(.init(
                identityId: dataFromTuple32(r.identity_id),
                tokenId: dataFromTuple32(r.token_id)
            ))
        }
    }

    do {
        try handler.persistTokenBalances(walletId: walletId, upserts: upserts, removals: removals)
        return 0
    } catch {
        return -1
    }
}

/// C shim for `on_persist_invitations_fn`. Deep-copies every all-POD
/// `InvitationEntryFFI` row into an owned `InvitationEntrySnapshot` (precomputing
/// `rawOutPoint` + the `encodeOutPoint` display key) and every removed-outpoint
/// tuple into owned `Data` before invoking the handler, so the Rust side can
/// reclaim its buffers the moment we return. Mirrors `persistAssetLocksCallback`.
/// Returns 0 when every invitation mutation was staged successfully. Returns
/// nonzero when any write was skipped, which fails the Rust persistence round
/// and rolls back the changeset, the invitation's asset lock and address pool
/// with it: all of them are stored or none, and `create_invitation` sends
/// nothing it could not store.
private func persistInvitationsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    upsertsPtr: UnsafePointer<InvitationEntryFFI>?,
    upsertsCount: UInt,
    removedPtr: UnsafePointer<FFIByteTuple36>?,
    removedCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var upserts: [PlatformWalletPersistenceHandler.InvitationEntrySnapshot] = []
    if upsertsCount > 0, let upsertsPtr = upsertsPtr {
        upserts.reserveCapacity(Int(upsertsCount))
        for i in 0..<Int(upsertsCount) {
            let e = upsertsPtr[i]
            // Outpoint tuple → 36-byte raw Data → display-order hex key.
            let outPointRaw = Swift.withUnsafeBytes(of: e.out_point) { Data($0) }
            let outPointHex = PersistentAssetLock.encodeOutPoint(rawBytes: outPointRaw)
            upserts.append(.init(
                outPointHex: outPointHex,
                rawOutPoint: outPointRaw,
                fundingIndexRaw: Int(e.funding_index),
                amountDuffs: Int64(bitPattern: e.amount_duffs),
                expiryUnix: Int(e.expiry_unix),
                createdAtSecs: Int(e.created_at_secs),
                hasInviter: e.has_inviter != 0,
                statusRaw: Int(e.status)
            ))
        }
    }

    var removed: [Data] = []
    if removedCount > 0, let removedPtr = removedPtr {
        removed.reserveCapacity(Int(removedCount))
        for i in 0..<Int(removedCount) {
            var tuple = removedPtr[i]
            let bytes = Swift.withUnsafeBytes(of: &tuple) { Data($0) }
            removed.append(bytes)
        }
    }

    // Signal failure (nonzero) so the Rust `store()` returns Err and
    // `create_invitation` does not fund an invitation that is not stored.
    return handler.persistInvitations(walletId: walletId, upserts: upserts, removed: removed) ? 0 : 1
}

/// C shim for `on_persist_dpns_name_states_fn`. Deep-copies every
/// `DpnsNameStateFFI` row — including its three Rust-owned C strings —
/// and every removed `DpnsNameStateKeyFFI` into owned Swift values before
/// invoking the handler, so Rust can run its string free-loop the moment
/// we return.
///
/// Returns 0 when every marketplace mutation was staged. A nonzero return
/// fails the Rust persistence round and rolls the changeset back, which is
/// reserved for genuine SwiftData fetch failures — a row whose identity
/// isn't staged yet is skipped and re-emitted by the next sync pass rather
/// than discarding the round's other writes.
private func persistDpnsNameStatesCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    rowsPtr: UnsafePointer<DpnsNameStateFFI>?,
    rowsCount: UInt,
    removedPtr: UnsafePointer<DpnsNameStateKeyFFI>?,
    removedCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var upserts: [PlatformWalletPersistenceHandler.DpnsNameStateSnapshot] = []
    if rowsCount > 0, let rowsPtr = rowsPtr {
        upserts.reserveCapacity(Int(rowsCount))
        for i in 0..<Int(rowsCount) {
            let r = rowsPtr[i]
            let documentId = dataFromTuple32(r.document_id)
            let counterparty: String? = r.has_counterparty
                ? dataFromTuple32(r.counterparty_id).toBase58String()
                : nil
            upserts.append(.init(
                documentIdBase58: documentId.toBase58String(),
                walletIdentityId: dataFromTuple32(r.wallet_identity_id),
                label: r.label.map { String(cString: $0) } ?? "",
                normalizedLabel: r.normalized_label.map { String(cString: $0) } ?? "",
                normalizedParentDomainName: r.normalized_parent_domain_name
                    .map { String(cString: $0) } ?? "",
                priceCredits: r.has_price ? r.price : nil,
                statusRaw: Int16(r.status),
                counterpartyIdBase58: counterparty,
                createdAtMs: r.created_at_ms == 0 ? nil : r.created_at_ms,
                updatedAtMs: r.updated_at_ms == 0 ? nil : r.updated_at_ms,
                transferredAtMs: r.transferred_at_ms == 0 ? nil : r.transferred_at_ms,
                lastSyncedAtMs: r.last_synced_at_ms
            ))
        }
    }

    var removed: [(documentIdBase58: String, walletIdentityId: Data)] = []
    if removedCount > 0, let removedPtr = removedPtr {
        removed.reserveCapacity(Int(removedCount))
        for i in 0..<Int(removedCount) {
            let key = removedPtr[i]
            removed.append((
                documentIdBase58: dataFromTuple32(key.document_id).toBase58String(),
                walletIdentityId: dataFromTuple32(key.wallet_identity_id)
            ))
        }
    }

    // A row whose normalized label didn't survive the C-string copy has
    // no usable uniqueness key, so it would upsert onto the wrong row.
    // Drop it here rather than corrupting the cache.
    let usable = upserts.filter { !$0.normalizedLabel.isEmpty }
    if usable.count != upserts.count {
        SDKLogger.event(
            "persistence_dpns_rows_dropped",
            category: .persistence,
            severity: .warning,
            fields: [
                "dropped_count": .integer(Int64(upserts.count - usable.count)),
                "reason": .publicText("unreadable_normalized_label"),
                "wallet_reference": .reference(walletId),
            ]
        )
    }
    if usable.isEmpty && removed.isEmpty {
        return 0
    }
    return handler.persistDpnsNameStates(walletId: walletId, upserts: usable, removed: removed)
        ? 0 : 1
}

/// C shim for `on_persist_asset_locks_fn`. Copies every
/// `AssetLockEntryFFI` row + every removed-outpoint tuple into
/// Swift-owned `Data` snapshots before invoking the handler so the
/// Rust-side `_storage` Vec can release the byte buffers as soon as
/// this trampoline returns.
///
/// Returns 0 when every asset-lock mutation was staged. A nonzero return
/// fails the Rust persistence round and rolls the changeset back, and is
/// reserved for a spend-visibility reconcile that could not read the TXOs
/// a now-final lock consumed — see `persistAssetLocks`. Acknowledging that
/// one would commit a terminal `Consumed` status over funding TXOs still
/// marked spendable, with no later upsert to repair them.
private func persistAssetLocksCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    upsertsPtr: UnsafePointer<AssetLockEntryFFI>?,
    upsertsCount: UInt,
    removedPtr: UnsafePointer<FFIByteTuple36>?,
    removedCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr,
          upsertsCount == 0 || upsertsPtr != nil,
          removedCount == 0 || removedPtr != nil else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var upserts: [PlatformWalletPersistenceHandler.AssetLockEntrySnapshot] = []
    if upsertsCount > 0, let upsertsPtr = upsertsPtr {
        upserts.reserveCapacity(Int(upsertsCount))
        for i in 0..<Int(upsertsCount) {
            let e = upsertsPtr[i]
            // Outpoint tuple → 36-byte raw → display-order hex string.
            let outPointRaw = Swift.withUnsafeBytes(of: e.out_point) { Data($0) }
            let outPointHex = PersistentAssetLock.encodeOutPoint(rawBytes: outPointRaw)
            // Consensus-encoded transaction bytes.
            let txBytes: Data
            if let ptr = e.transaction_bytes, e.transaction_bytes_len > 0 {
                txBytes = Data(bytes: ptr, count: Int(e.transaction_bytes_len))
            } else {
                txBytes = Data()
            }
            // Optional bincode-encoded proof.
            let proofBytes: Data?
            if let ptr = e.proof_bytes, e.proof_bytes_len > 0 {
                proofBytes = Data(bytes: ptr, count: Int(e.proof_bytes_len))
            } else {
                proofBytes = nil
            }
            upserts.append(.init(
                outPointHex: outPointHex,
                transactionBytes: txBytes,
                fundingTypeRaw: Int(e.funding_type),
                identityIndexRaw: Int32(bitPattern: e.identity_index),
                accountIndexRaw: Int32(bitPattern: e.account_index),
                amountDuffs: Int64(bitPattern: e.amount_duffs),
                statusRaw: Int(e.status),
                proofBytes: proofBytes
            ))
        }
    }

    var removed: [Data] = []
    if removedCount > 0, let removedPtr = removedPtr {
        removed.reserveCapacity(Int(removedCount))
        for i in 0..<Int(removedCount) {
            var tuple = removedPtr[i]
            let bytes = Swift.withUnsafeBytes(of: &tuple) { Data($0) }
            removed.append(bytes)
        }
    }

    return handler.persistAssetLocks(
        walletId: walletId,
        upserts: upserts,
        removed: removed
    ) ? 0 : 1
}

/// C shim for `on_persist_contacts_fn`. Same snapshot + cast pattern
/// as the identities callback — copies every `ContactRequestFFI` /
/// `ContactRequestRemovalFFI` row into Swift-owned tuples before
/// invoking the handler so the matching `free_contact_requests_ffi`
/// pass on the Rust side runs cleanly the moment we return.
///
/// The `removed_sent` and `removed_incoming` arrays come in as two
/// parallel `*const ContactRequestRemovalFFI` slots; we keep them
/// separate through the snapshot too because the handler uses the
/// arrival bucket to decide which `is_outgoing` row to delete.
///
/// The trailing `ignored` array carries the per-sender ignore deltas —
/// POD rows (no heap payloads), copied into snapshots like everything
/// else. Each row's `is_ignored` bit says persist (ignore) vs delete
/// (un-ignore).
private func persistContactsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    upsertsPtr: UnsafePointer<ContactRequestFFI>?,
    upsertsCount: UInt,
    removedSentPtr: UnsafePointer<ContactRequestRemovalFFI>?,
    removedSentCount: UInt,
    removedIncomingPtr: UnsafePointer<ContactRequestRemovalFFI>?,
    removedIncomingCount: UInt,
    ignoredPtr: UnsafePointer<ContactIgnoredSenderFFI>?,
    ignoredCount: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return -1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var upserts: [PlatformWalletPersistenceHandler.ContactRequestSnapshot] = []
    if upsertsCount > 0, let upsertsPtr = upsertsPtr {
        upserts.reserveCapacity(Int(upsertsCount))
        for i in 0..<Int(upsertsCount) {
            let e = upsertsPtr[i]
            // `encrypted_public_key` is always populated on a
            // well-formed `ContactRequest` document — Rust's
            // `allocate_byte_buffer` only returns `(null, 0)` for an
            // empty slice, which is invalid for this field. Treat a
            // null pointer here defensively as an empty `Data` rather
            // than panicking; the unique constraint still upserts the
            // row, the row just won't decrypt.
            let encryptedPublicKey: Data
            if let pkPtr = e.encrypted_public_key, e.encrypted_public_key_len > 0 {
                encryptedPublicKey = Data(bytes: pkPtr, count: Int(e.encrypted_public_key_len))
            } else {
                encryptedPublicKey = Data()
            }
            let encryptedAccountLabel: Data?
            if let labelPtr = e.encrypted_account_label, e.encrypted_account_label_len > 0 {
                encryptedAccountLabel = Data(
                    bytes: labelPtr,
                    count: Int(e.encrypted_account_label_len)
                )
            } else {
                encryptedAccountLabel = nil
            }
            let autoAcceptProof: Data?
            if let proofPtr = e.auto_accept_proof, e.auto_accept_proof_len > 0 {
                autoAcceptProof = Data(bytes: proofPtr, count: Int(e.auto_accept_proof_len))
            } else {
                autoAcceptProof = nil
            }
            let encryptedShieldedAddress: Data?
            if let addressPtr = e.encrypted_shielded_address, e.encrypted_shielded_address_len > 0 {
                encryptedShieldedAddress = Data(
                    bytes: addressPtr,
                    count: Int(e.encrypted_shielded_address_len)
                )
            } else {
                encryptedShieldedAddress = nil
            }
            let acceptedAccounts: [UInt32]
            if let acceptedPtr = e.accepted_accounts, e.accepted_accounts_len > 0 {
                acceptedAccounts = Array(
                    UnsafeBufferPointer(start: acceptedPtr, count: Int(e.accepted_accounts_len))
                )
            } else {
                acceptedAccounts = []
            }

            upserts.append(.init(
                ownerIdentityId: dataFromTuple32(e.owner_id),
                contactIdentityId: dataFromTuple32(e.contact_id),
                isOutgoing: e.is_outgoing,
                senderKeyIndex: e.sender_key_index,
                recipientKeyIndex: e.recipient_key_index,
                accountReference: e.account_reference,
                encryptedPublicKey: encryptedPublicKey,
                encryptedAccountLabel: encryptedAccountLabel,
                autoAcceptProof: autoAcceptProof,
                coreHeightCreatedAt: e.core_height_created_at,
                createdAtMillis: e.created_at,
                paymentChannelBroken: e.payment_channel_broken,
                contactAlias: e.alias.map { String(cString: $0) },
                contactNote: e.note.map { String(cString: $0) },
                contactHidden: e.is_hidden,
                contactAccountLabel: e.contact_account_label.map { String(cString: $0) },
                contactAcceptedAccounts: acceptedAccounts,
                encryptedShieldedAddress: encryptedShieldedAddress,
                contactShieldedAddress: e.has_contact_shielded_address
                    ? withUnsafeBytes(of: e.contact_shielded_address) { Data($0) }
                    : nil,
                externalAccountReference: e.has_external_account_reference
                    ? e.external_account_reference
                    : nil
            ))
        }
    }

    var removedSent: [PlatformWalletPersistenceHandler.ContactRequestRemovalSnapshot] = []
    if removedSentCount > 0, let removedSentPtr = removedSentPtr {
        removedSent.reserveCapacity(Int(removedSentCount))
        for i in 0..<Int(removedSentCount) {
            let r = removedSentPtr[i]
            removedSent.append(.init(
                ownerIdentityId: dataFromTuple32(r.owner_id),
                contactIdentityId: dataFromTuple32(r.contact_id)
            ))
        }
    }

    var removedIncoming: [PlatformWalletPersistenceHandler.ContactRequestRemovalSnapshot] = []
    if removedIncomingCount > 0, let removedIncomingPtr = removedIncomingPtr {
        removedIncoming.reserveCapacity(Int(removedIncomingCount))
        for i in 0..<Int(removedIncomingCount) {
            let r = removedIncomingPtr[i]
            removedIncoming.append(.init(
                ownerIdentityId: dataFromTuple32(r.owner_id),
                contactIdentityId: dataFromTuple32(r.contact_id)
            ))
        }
    }

    var ignored: [PlatformWalletPersistenceHandler.ContactIgnoredSenderSnapshot] = []
    if ignoredCount > 0, let ignoredPtr = ignoredPtr {
        ignored.reserveCapacity(Int(ignoredCount))
        for i in 0..<Int(ignoredCount) {
            let r = ignoredPtr[i]
            ignored.append(.init(
                ownerIdentityId: dataFromTuple32(r.owner_id),
                senderIdentityId: dataFromTuple32(r.sender_id),
                isIgnored: r.is_ignored
            ))
        }
    }

    // A contact row that cannot be staged fails the round rather than
    // acknowledging it without the row (see `persistContacts`).
    do {
        try handler.persistContacts(
            walletId: walletId,
            upserts: upserts,
            removedSent: removedSent,
            removedIncoming: removedIncoming,
            ignored: ignored
        )
        return 0
    } catch {
        return -1
    }
}

/// Copy a fixed 32-byte C tuple into an owned `Data`. Used by the
/// identity-persistence callbacks where Rust hands over `[u8; 32]`
/// fields as `(UInt8, UInt8, ...)` tuples.
@inline(__always)
private func dataFromTuple32(_ tuple: FFIByteTuple32) -> Data {
    var value = tuple
    return Swift.withUnsafeBytes(of: &value) { Data($0) }
}

/// Copy a fixed 20-byte C tuple into an owned `Data`. Identical
/// idiom to `dataFromTuple32`, just for RIPEMD160(SHA256) pubkey
/// hashes on identity-key entries.
@inline(__always)
private func dataFromTuple20(_ tuple: FFIByteTuple20) -> Data {
    var value = tuple
    return Swift.withUnsafeBytes(of: &value) { Data($0) }
}

private func persistWalletMetadataCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    network: FFINetwork,
    walletGroupIdPtr: UnsafePointer<UInt8>?,
    birthHeight: UInt32
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    let walletGroupId = walletGroupIdPtr.map { Data(bytes: $0, count: 32) } ?? Data()
    do {
        try handler.persistWalletMetadata(
            walletId: walletId,
            network: Network(ffiNetwork: network),
            walletGroupId: walletGroupId,
            birthHeight: birthHeight
        )
        return 0
    } catch {
        return -1
    }
}

// MARK: - Shielded persistence (Orchard)
//
// Mirror of the four `on_persist_shielded_*_fn` callbacks declared
// in `rs-platform-wallet-ffi/src/persistence.rs` plus the matching
// load callbacks used at boot to rehydrate `SubwalletState`s.

private func persistShieldedNotesCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    entriesPtr: UnsafePointer<ShieldedNoteFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context, let walletIdPtr = walletIdPtr else { return 0 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var snapshots: [PlatformWalletPersistenceHandler.ShieldedNoteSnapshot] = []
    if count > 0, let entriesPtr = entriesPtr {
        snapshots.reserveCapacity(Int(count))
        for i in 0..<Int(count) {
            let e = entriesPtr[i]
            let noteData: Data
            if let dataPtr = e.note_data_ptr, e.note_data_len > 0 {
                noteData = Data(bytes: dataPtr, count: Int(e.note_data_len))
            } else {
                noteData = Data()
            }
            snapshots.append(.init(
                walletId: dataFromTuple32(e.wallet_id),
                accountIndex: e.account_index,
                position: e.position,
                cmx: dataFromTuple32(e.cmx),
                nullifier: dataFromTuple32(e.nullifier),
                blockHeight: e.block_height,
                isSpent: e.is_spent != 0,
                value: e.value,
                noteData: noteData
            ))
        }
    }
    do {
        try handler.persistShieldedNotes(walletId: walletId, snapshots: snapshots)
        return 0
    } catch {
        return -1
    }
}

private func persistShieldedNullifiersSpentCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    entriesPtr: UnsafePointer<ShieldedNullifierSpentFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context, let walletIdPtr = walletIdPtr else { return 0 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var entries: [(walletId: Data, accountIndex: UInt32, nullifier: Data)] = []
    if count > 0, let entriesPtr = entriesPtr {
        entries.reserveCapacity(Int(count))
        for i in 0..<Int(count) {
            let e = entriesPtr[i]
            entries.append((
                walletId: dataFromTuple32(e.wallet_id),
                accountIndex: e.account_index,
                nullifier: dataFromTuple32(e.nullifier)
            ))
        }
    }
    do {
        try handler.persistShieldedNullifiersSpent(walletId: walletId, entries: entries)
        return 0
    } catch {
        return -1
    }
}

private func persistShieldedOutgoingNotesCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    entriesPtr: UnsafePointer<ShieldedOutgoingNoteFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context, let walletIdPtr = walletIdPtr else { return 0 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var snapshots: [PlatformWalletPersistenceHandler.ShieldedOutgoingNoteSnapshot] = []
    if count > 0, let entriesPtr = entriesPtr {
        snapshots.reserveCapacity(Int(count))
        for i in 0..<Int(count) {
            let e = entriesPtr[i]
            // Copy the `recipient` (43-byte fixed tuple) and `memo`
            // (Rust-owned heap buffer) out now — both pointers are
            // only valid for this callback window.
            let recipient = Swift.withUnsafeBytes(of: e.recipient) { Data($0) }
            let memo: Data
            if let memoPtr = e.memo_ptr, e.memo_len > 0 {
                memo = Data(bytes: memoPtr, count: Int(e.memo_len))
            } else {
                memo = Data()
            }
            snapshots.append(.init(
                walletId: dataFromTuple32(e.wallet_id),
                accountIndex: e.account_index,
                cmx: dataFromTuple32(e.cmx),
                recipient: recipient,
                value: e.value,
                memo: memo,
                blockHeight: e.block_height
            ))
        }
    }
    do {
        try handler.persistShieldedOutgoingNotes(walletId: walletId, snapshots: snapshots)
        return 0
    } catch {
        return -1
    }
}

private func persistShieldedActivityCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    entriesPtr: UnsafePointer<ShieldedActivityFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context, let walletIdPtr = walletIdPtr else { return 0 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var snapshots: [PlatformWalletPersistenceHandler.ShieldedActivitySnapshot] = []
    if count > 0, let entriesPtr = entriesPtr {
        snapshots.reserveCapacity(Int(count))
        for i in 0..<Int(count) {
            let e = entriesPtr[i]
            // Copy every pointer-backed field out now — the Rust
            // pointers are only valid for this callback window.
            func data(_ ptr: UnsafePointer<UInt8>?, _ len: UInt) -> Data {
                if let ptr = ptr, len > 0 { return Data(bytes: ptr, count: Int(len)) }
                return Data()
            }
            let counterparty = data(e.counterparty_ptr, UInt(e.counterparty_len))
            let memo = data(e.memo_ptr, UInt(e.memo_len))
            // The counts are Rust-supplied: use checked multiplication so
            // a corrupt row degrades to an empty linkage instead of a
            // trapped overflow crashing the callback path.
            func byteLen(_ count: UInt) -> UInt {
                let (value, overflow) = count.multipliedReportingOverflow(by: 32)
                return overflow ? 0 : value
            }
            let noteCmxs = data(e.note_cmxs_ptr, byteLen(UInt(e.note_cmxs_count)))
            let spentNullifiers = data(e.spent_nullifiers_ptr, byteLen(UInt(e.spent_nullifiers_count)))
            let identityId = e.has_identity_id != 0 ? dataFromTuple32(e.identity_id) : Data()
            snapshots.append(.init(
                walletId: dataFromTuple32(e.wallet_id),
                accountIndex: e.account_index,
                entryId: dataFromTuple32(e.entry_id),
                kindTag: Int(e.kind_tag),
                direction: Int(e.direction),
                status: Int(e.status),
                amount: e.amount,
                fee: e.fee,
                hasFee: e.has_fee != 0,
                blockHeight: e.block_height,
                hasBlockHeight: e.has_block_height != 0,
                createdAtMs: e.created_at_ms,
                minNotePosition: e.min_note_position,
                hasMinNotePosition: e.has_min_note_position != 0,
                identityId: identityId,
                counterparty: counterparty,
                memo: memo,
                noteCmxs: noteCmxs,
                spentNullifiers: spentNullifiers
            ))
        }
    }
    do {
        try handler.persistShieldedActivity(walletId: walletId, snapshots: snapshots)
        return 0
    } catch {
        return -1
    }
}

private func persistShieldedSyncedIndicesCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    entriesPtr: UnsafePointer<ShieldedSyncedIndexFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context, let walletIdPtr = walletIdPtr else { return 0 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var entries: [(walletId: Data, accountIndex: UInt32, lastSyncedIndex: UInt64)] = []
    if count > 0, let entriesPtr = entriesPtr {
        entries.reserveCapacity(Int(count))
        for i in 0..<Int(count) {
            let e = entriesPtr[i]
            entries.append((
                walletId: dataFromTuple32(e.wallet_id),
                accountIndex: e.account_index,
                lastSyncedIndex: e.last_synced_index
            ))
        }
    }
    do {
        try handler.persistShieldedSyncedIndices(walletId: walletId, entries: entries)
        return 0
    } catch {
        return -1
    }
}

private func loadShieldedNotesCallback(
    context: UnsafeMutableRawPointer?,
    outEntries: UnsafeMutablePointer<UnsafePointer<ShieldedNoteRestoreFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context = context, let outEntries = outEntries, let outCount = outCount else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let (entries, count, errored) = handler.loadShieldedNotes()
    outEntries.pointee = entries
    outCount.pointee = UInt(count)
    return errored ? 1 : 0
}

private func loadShieldedNotesFreeCallback(
    context: UnsafeMutableRawPointer?,
    entries: UnsafePointer<ShieldedNoteRestoreFFI>?,
    _ count: UInt
) {
    guard let context = context else { return }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    handler.loadShieldedNotesFree(entries: entries.map(UnsafeRawPointer.init))
}

private func loadShieldedOutgoingNotesCallback(
    context: UnsafeMutableRawPointer?,
    outEntries: UnsafeMutablePointer<UnsafePointer<ShieldedOutgoingNoteRestoreFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context = context, let outEntries = outEntries, let outCount = outCount else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let (entries, count, errored) = handler.loadShieldedOutgoingNotes()
    outEntries.pointee = entries
    outCount.pointee = UInt(count)
    return errored ? 1 : 0
}

private func loadShieldedOutgoingNotesFreeCallback(
    context: UnsafeMutableRawPointer?,
    entries: UnsafePointer<ShieldedOutgoingNoteRestoreFFI>?,
    _ count: UInt
) {
    guard let context = context else { return }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    handler.loadShieldedOutgoingNotesFree(entries: entries.map(UnsafeRawPointer.init))
}

private func loadShieldedActivityCallback(
    context: UnsafeMutableRawPointer?,
    outEntries: UnsafeMutablePointer<UnsafePointer<ShieldedActivityRestoreFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context = context, let outEntries = outEntries, let outCount = outCount else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let (entries, count, errored) = handler.loadShieldedActivity()
    outEntries.pointee = entries
    outCount.pointee = UInt(count)
    return errored ? 1 : 0
}

private func loadShieldedActivityFreeCallback(
    context: UnsafeMutableRawPointer?,
    entries: UnsafePointer<ShieldedActivityRestoreFFI>?,
    _ count: UInt
) {
    guard let context = context else { return }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    handler.loadShieldedActivityFree(entries: entries.map(UnsafeRawPointer.init))
}

private func loadShieldedSyncStatesCallback(
    context: UnsafeMutableRawPointer?,
    outEntries: UnsafeMutablePointer<UnsafePointer<ShieldedSubwalletSyncStateFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context = context, let outEntries = outEntries, let outCount = outCount else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let (entries, count, errored) = handler.loadShieldedSyncStates()
    outEntries.pointee = entries
    outCount.pointee = UInt(count)
    return errored ? 1 : 0
}

private func loadShieldedSyncStatesFreeCallback(
    context: UnsafeMutableRawPointer?,
    entries: UnsafePointer<ShieldedSubwalletSyncStateFFI>?,
    _ count: UInt
) {
    guard let context = context else { return }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    handler.loadShieldedSyncStatesFree(entries: entries.map(UnsafeRawPointer.init))
}

private func persistShieldedViewingKeysCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    entriesPtr: UnsafePointer<ShieldedViewingKeyFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context, let walletIdPtr = walletIdPtr else { return 0 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var entries: [(walletId: Data, accountIndex: UInt32, fvkBytes: Data)] = []
    if count > 0, let entriesPtr = entriesPtr {
        entries.reserveCapacity(Int(count))
        for i in 0..<Int(count) {
            let e = entriesPtr[i]
            let fvkBytes = Swift.withUnsafeBytes(of: e.fvk_bytes) { Data($0) }
            entries.append((
                walletId: dataFromTuple32(e.wallet_id),
                accountIndex: e.account_index,
                fvkBytes: fvkBytes
            ))
        }
    }
    do {
        try handler.persistShieldedViewingKeys(walletId: walletId, entries: entries)
        return 0
    } catch {
        return -1
    }
}

private func loadShieldedViewingKeysCallback(
    context: UnsafeMutableRawPointer?,
    outEntries: UnsafeMutablePointer<UnsafePointer<ShieldedViewingKeyRestoreFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context = context, let outEntries = outEntries, let outCount = outCount else {
        return 1
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let (entries, count, errored) = handler.loadShieldedViewingKeys()
    outEntries.pointee = entries
    outCount.pointee = UInt(count)
    return errored ? 1 : 0
}

private func loadShieldedViewingKeysFreeCallback(
    context: UnsafeMutableRawPointer?,
    entries: UnsafePointer<ShieldedViewingKeyRestoreFFI>?,
    _ count: UInt
) {
    guard let context = context else { return }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    handler.loadShieldedViewingKeysFree(entries: entries.map(UnsafeRawPointer.init))
}

// MARK: - Core tx-record persister fallback

/// C shim for `on_get_core_tx_record_fn`. Calls
/// `PlatformWalletPersistenceHandler.coreTxRecord(...)` and writes
/// the row's actual context kind, block info (when applicable), and
/// raw transaction bytes to the Rust-owned output pointers.
///
/// The transaction bytes are allocated here via
/// `UnsafeMutablePointer<UInt8>.allocate(capacity:)` and the
/// allocation is owned by the Rust side until it invokes
/// `getCoreTxRecordFreeCallback` below — Rust calls free exactly
/// once per hit.
///
/// Output contract:
/// - Sets `*outFound = true` and populates `outContextKind` (and
///   the three block fields when context is 2 or 3, plus the tx
///   bytes pointer + length) on a hit; returns `0`.
/// - Sets `*outFound = false` on a miss; returns `0`.
/// - Returns `1` when the SwiftData fetch fails. Rust's
///   `get_core_tx_record` still reads that as a miss (the asset-lock
///   and DashPay callers retry); the accounting backfill's strict
///   read fails its round instead of reading a wallet input as
///   foreign.
private func getCoreTxRecordCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    txidPtr: UnsafePointer<UInt8>?,
    outContextKind: UnsafeMutablePointer<UInt8>?,
    outBlockHeight: UnsafeMutablePointer<UInt32>?,
    outBlockHash: UnsafeMutablePointer<UInt8>?,
    outBlockTimestamp: UnsafeMutablePointer<UInt32>?,
    outTxBytes: UnsafeMutablePointer<UnsafePointer<UInt8>?>?,
    outTxBytesLen: UnsafeMutablePointer<UInt>?,
    outFound: UnsafeMutablePointer<Bool>?
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr,
          let txidPtr = txidPtr,
          let outFound = outFound else {
        return 0
    }
    outFound.pointee = false
    outTxBytes?.pointee = nil
    outTxBytesLen?.pointee = 0

    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    let txid = Data(bytes: txidPtr, count: 32)

    let found: (context: UInt32, blockHeight: UInt32, blockHash: Data, blockTimestamp: UInt32, transactionData: Data)?
    do {
        found = try handler.coreTxRecord(walletId: walletId, txid: txid)
    } catch {
        SDKLogger.event(
            "persistence_core_tx_record_read_failed", category: .persistence, severity: .error,
            fields: ["wallet_reference": .reference(walletId)], error: error
        )
        return 1
    }
    guard let row = found else {
        // Miss — outFound already set to false above.
        return 0
    }

    outContextKind?.pointee = UInt8(row.context)
    outBlockHeight?.pointee = row.blockHeight
    outBlockTimestamp?.pointee = row.blockTimestamp
    if let outBlockHash = outBlockHash {
        // `coreTxRecord` returns a 32-byte `blockHash` (real for
        // in-block / chain-locked rows, zeroed placeholder for
        // mempool / IS rows that the Rust side will ignore), so
        // this copy is bounded.
        row.blockHash.copyBytes(
            to: UnsafeMutableBufferPointer(start: outBlockHash, count: 32),
            count: 32
        )
    }

    // Hand the tx bytes to Rust. The buffer outlives this callback
    // — Rust calls `getCoreTxRecordFreeCallback` to release it.
    let len = row.transactionData.count
    let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: len)
    row.transactionData.copyBytes(
        to: UnsafeMutableBufferPointer(start: buffer, count: len),
        count: len
    )
    outTxBytes?.pointee = UnsafePointer(buffer)
    outTxBytesLen?.pointee = UInt(len)

    outFound.pointee = true
    return 0
}

/// Paired free callback for `on_get_core_tx_record_free_fn`.
/// Releases the buffer `getCoreTxRecordCallback` allocated above.
/// `UInt8` is trivial so no `deinitialize(count:)` is required —
/// `deallocate()` alone matches the `allocate(capacity:)`.
private func getCoreTxRecordFreeCallback(
    context: UnsafeMutableRawPointer?,
    txBytes: UnsafePointer<UInt8>?,
    _ txBytesLen: UInt
) {
    guard let txBytes = txBytes else { return }
    UnsafeMutablePointer(mutating: txBytes).deallocate()
    _ = context
    _ = txBytesLen
}

/// C shim for `on_list_wallet_core_txids_fn`. Returns a contiguous
/// `count * 32` byte buffer of raw txids in wire order plus a parallel
/// `count`-byte flags buffer (bit `0x01` = the wallet funded the
/// transaction).
private func listWalletCoreTxidsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    outTxids: UnsafeMutablePointer<UnsafePointer<UInt8>?>?,
    outFlags: UnsafeMutablePointer<UnsafePointer<UInt8>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    // Non-zero on a missing argument: reporting success here would hand Rust
    // an empty enumeration that it cannot tell apart from a wallet with no
    // transactions.
    guard let context = context,
          let walletIdPtr = walletIdPtr,
          let outTxids = outTxids,
          let outFlags = outFlags,
          let outCount = outCount else {
        return -1
    }

    outTxids.pointee = nil
    outFlags.pointee = nil
    outCount.pointee = 0

    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    let (txids, errored) = handler.walletCoreTxids(walletId: walletId)
    guard !errored else {
        return -1
    }
    guard !txids.isEmpty else {
        return 0
    }

    let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: txids.count * 32)
    let flags = UnsafeMutablePointer<UInt8>.allocate(capacity: txids.count)
    // Pack only well-formed txids and report how many were packed. Skipping a
    // malformed one while still reporting `txids.count` would leave its slot
    // uninitialized and hand Rust 32 bytes of garbage as a txid.
    var packed = 0
    for row in txids where row.txid.count == 32 {
        row.txid.copyBytes(to: buffer.advanced(by: packed * 32), count: 32)
        flags.advanced(by: packed).pointee = row.spendsWalletInput ? 0x01 : 0x00
        packed += 1
    }
    guard packed > 0 else {
        buffer.deallocate()
        flags.deallocate()
        return 0
    }
    outTxids.pointee = UnsafePointer(buffer)
    outFlags.pointee = UnsafePointer(flags)
    outCount.pointee = UInt(packed)
    return 0
}

/// Paired free callback for `on_list_wallet_core_txids_free_fn`.
private func listWalletCoreTxidsFreeCallback(
    context: UnsafeMutableRawPointer?,
    txids: UnsafePointer<UInt8>?,
    flags: UnsafePointer<UInt8>?,
    _ count: UInt
) {
    if let txids = txids {
        UnsafeMutablePointer(mutating: txids).deallocate()
    }
    if let flags = flags {
        UnsafeMutablePointer(mutating: flags).deallocate()
    }
    _ = context
}

/// C shim for `on_persist_dashpay_payments_fn`. Copies every
/// `DashpayPaymentPersistEntryFFI` row into a Swift-owned
/// `DashPayPayment` (grouped by owner identity) before invoking the
/// handler, so the Rust side can drop its backing strings the moment
/// we return. Rows without a txid pointer are skipped defensively —
/// the Rust builder documents `txid` as always non-null.
///
/// Always returns 0: a missing owner identity parks the group on
/// `deferredPaymentUpserts` — staged before the round's single save,
/// with a still-unresolvable owner failing the round — and a commit
/// failure is reported through the round's `on_changeset_end_fn`
/// return, so per-batch failure signaling here would be redundant.
private func persistDashpayPaymentsCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    entriesPtr: UnsafePointer<DashpayPaymentPersistEntryFFI>?,
    count: UInt
) -> Int32 {
    guard let context = context,
          let walletIdPtr = walletIdPtr else {
        return 0
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)

    var entriesByOwner: [Data: [DashPayPayment]] = [:]
    if count > 0, let entriesPtr = entriesPtr {
        for i in 0..<Int(count) {
            let e = entriesPtr[i]
            guard let txidPtr = e.txid else { continue }
            var ownerRaw = e.owner_identity_id
            let ownerId = Swift.withUnsafeBytes(of: &ownerRaw) { Data($0) }
            var counterpartyRaw = e.counterparty_id
            let counterpartyId = Swift.withUnsafeBytes(of: &counterpartyRaw) { Data($0) }
            // Unknown discriminants fall back to `.sent` / `.pending`
            // rather than dropping the row — same forward-compat
            // posture as `DashPayPayment.init(ffi:)`.
            let payment = DashPayPayment(
                counterpartyId: counterpartyId,
                amountDuffs: e.amount_duffs,
                direction: DashPayPaymentDirection(rawValue: e.direction_raw) ?? .sent,
                status: DashPayPaymentStatus(rawValue: e.status_raw) ?? .pending,
                txid: String(cString: txidPtr),
                memo: e.memo.map { String(cString: $0) }
            )
            entriesByOwner[ownerId, default: []].append(payment)
        }
    }
    guard !entriesByOwner.isEmpty else { return 0 }

    handler.persistDashpayPayments(walletId: walletId, entriesByOwner: entriesByOwner)
    return 0
}

// MARK: - Credit verdicts

/// The `verdict` codes of `UtxoCreditVerdictFFI`, mirroring the
/// `UTXO_CREDIT_VERDICT_*` constants in
/// `rs-platform-wallet-ffi/src/core_wallet_types.rs`. Kept as typed Swift
/// constants so the `switch` in `upsertUtxo` compares like with like.
private enum UtxoCreditVerdictCode {
    /// The wallet observed a block at `spent_at_height` spending the
    /// outpoint before the output was recognised (rust-dashcore#649 skip;
    /// the spender may be unrecorded — rust-dashcore#992).
    static let observedSpent: UInt8 = 1
    /// The record is unconfirmed and one of its inputs was already spent
    /// in a block; nothing it created was credited.
    static let doomed: UInt8 = 2
    /// Not credited for a reason the bridge cannot name; no context.
    static let uncredited: UInt8 = 3
}

/// Per-round tally of how `upsertUtxo` applied the engine's credit
/// verdicts. Logged as counts by `endChangeset`.
private struct UtxoCreditVerdictTally {
    /// Rows written spent on an observed-spent verdict.
    var observedSpent = 0
    /// Rows written spent on a doomed verdict.
    var doomed = 0
    /// Rows that were already spent when their verdict arrived.
    var alreadySpent = 0
    /// Context-free verdicts, which only vetoed the recovery clear.
    var uncredited = 0

    var total: Int { observedSpent + doomed + alreadySpent + uncredited }
}

// MARK: - Core TXO store reconcile

/// One step of the store reconcile, run on `serialQueue` as its own
/// closure so a Rust persistence round is never interleaved with a
/// half-applied step (see `PlatformWalletManager.runCoreTxoReconcile`).
enum CoreTxoReconcileStep<T: Sendable>: Sendable {
    /// A Rust changeset round is open; nothing was read or written — saving
    /// mid-round would commit the round's staged rows early. The run does
    /// not wait for it: a deferred page read or heal step stops the run with
    /// that page not reported applied, and the run is finished as deferred,
    /// so the wallet's next run reads the page again. The classify apply,
    /// which runs under an engine guard, answers a stale page instead.
    case retryLater
    /// The run was stopped (`isCancelled`) by the time the step reached the
    /// queue; nothing was read or written.
    case stopped
    /// The step's writes failed to save and were rolled back.
    case failed
    case done(T)
}

/// One unspent store row of the wallet, with the query the engine
/// classifies it by.
struct CoreTxoStoreUnspentRow: Sendable {
    let outpoint: Data
    let amount: UInt64
    let query: CoreOutpointOwnershipQuery
}

/// A page of `CoreTxoStoreUnspentRow`s. `fetched` counts every row the
/// page read before the wallet filter, so an offset walk can advance
/// exactly.
struct CoreTxoStoreUnspentPage: Sendable {
    let rows: [CoreTxoStoreUnspentRow]
    let fetched: Int
    let hasMore: Bool
    /// This wallet's rows set aside because they name no account (or carry
    /// no well-formed txid): nothing the engine could be asked about.
    let unresolvedAccount: Int
    /// `committedRoundGeneration` as read together with the rows.
    let generation: UInt64
}

/// Counts from one heal step.
struct CoreTxoHealCounts: Sendable {
    var inserted = 0
    var insertedDuffs: UInt64 = 0
    /// Rows the drain of pending inputs wrote spent on insert — not repairs.
    var healedSpent = 0
    var alreadyPresent = 0
    var skippedImmature = 0
    var skippedUnresolvedAccount = 0
    /// Coins whose address has no row under the resolved account.
    var skippedMissingAddress = 0
    var skippedInvalid = 0
}

/// Counts from one classify-apply step.
struct CoreTxoFlipCounts: Sendable {
    var flipped = 0
    var flippedDuffs: UInt64 = 0
    var unspent = 0
    var unknown = 0
    var notOwned = 0
    /// Rows that changed under the walk (already spent, or gone).
    var stale = 0
    /// A round committed between the read and the apply, or one is open at
    /// the apply: nothing written, the page is classified again.
    var staleGeneration = false
}

extension PlatformWalletPersistenceHandler {
    /// Heal pass: insert every engine coin in `rows` that the store lacks
    /// and the engine's verdict calls eligible — never touch a row that
    /// exists.
    ///
    /// A row is inserted exactly as `upsertUtxo` would insert it (stub
    /// parent transaction when the record is absent, account relationship,
    /// wallet denorm, address link, pending-input drain) so both writers
    /// honour the same rules. In order: a txid that is not 32 bytes, or the
    /// engine's `invalid` verdict (no script or no address), is skipped as
    /// invalid; the engine's `immature` verdict (not confirmed, or not deep
    /// enough at the run's tip — a fresh coin can still reorg or, for
    /// coinbase, be immature) is skipped and ages into a later run; an
    /// outpoint the store holds is already present; a coin whose owning
    /// account has no store row is skipped and counted rather than filed
    /// unowned, because the restore loader routes by account and an unowned
    /// row would be dropped at the next launch, recreating the loss; a coin
    /// whose address has no store row under that same account is skipped and
    /// counted as a missing address, because the restore loader rebuilds each
    /// account's address pool from its own address rows and the coin would
    /// come back with no derivation path, unspendable — a later run heals it
    /// once the address is saved under the account. Inserted rows are `isConfirmed == true`
    /// — an eligible coin is engine-confirmed. A store read that fails is
    /// not a skip: the step fails and the run stops, like the unspent-page
    /// read in the classify pass. `isCancelled` is checked on the queue before anything is read:
    /// wallet deletion moves the run's epoch before its cascade runs here.
    func reconcileHealMissingTxos(
        walletId: Data,
        rows: [CoreTxoHealRow],
        isCancelled: () -> Bool
    ) -> CoreTxoReconcileStep<CoreTxoHealCounts> {
        onQueue {
            guard !isCancelled() else { return .stopped }
            guard !inChangeset else { return .retryLater }
            var counts = CoreTxoHealCounts()
            // Outpoints written, logged once the step saved.
            var healedOutpoints: [Data] = []
            var healedSpentOutpoints: [Data] = []
            for healRow in rows {
                let row = healRow.utxo
                guard row.txid.count == 32 else {
                    counts.skippedInvalid += 1
                    continue
                }
                // Which coins may be healed is the engine's call
                // (`txo_heal_verdict`); a contact's watch-only coin is never
                // offered at all.
                switch healRow.verdict {
                case .eligible:
                    break
                case .immature:
                    counts.skippedImmature += 1
                    continue
                case .invalid:
                    counts.skippedInvalid += 1
                    continue
                }
                let outpoint = row.outpoint
                let present: PersistentTxo?
                do {
                    present = try fetchTxoRowChecked(outpoint: outpoint)
                } catch {
                    return reconcileReadFailed(walletId: walletId, error: error)
                }
                if present != nil {
                    counts.alreadyPresent += 1
                    continue
                }
                let accountRow: PersistentAccount?
                do {
                    accountRow = try findAccountRow(walletId: walletId, key: row.account)
                } catch {
                    return reconcileReadFailed(walletId: walletId, error: error)
                }
                guard let account = accountRow else {
                    counts.skippedUnresolvedAccount += 1
                    continue
                }
                // The restore loader rebuilds each account's address pool
                // from its own address rows only, so a coin whose address
                // is not saved under this account would come back with no
                // derivation path and fail every send that selects it. Wait
                // until the address row exists under the account.
                let addressRow: PersistentCoreAddress?
                do {
                    addressRow = try coreAddressRowChecked(
                        walletId: walletId, account: account, address: row.address)
                } catch {
                    return reconcileReadFailed(walletId: walletId, error: error)
                }
                guard let coreAddr = addressRow else {
                    counts.skippedMissingAddress += 1
                    continue
                }
                // Both reads below are throwing: a failed parent read taken
                // as a miss would insert a stub under the parent's unique
                // txid and the save could overwrite its bytes and context;
                // a failed pending-input read taken as "no claims" would
                // write a covered coin unspent and report it repaired.
                // Read before anything is staged for this row.
                let existingTx: PersistentTransaction?
                let pendingRows: [PersistentPendingInput]
                do {
                    existingTx = try fetchTransactionRow(txid: row.txid, prefetching: [])
                    pendingRows = try pendingInputRowsChecked(outpoint: outpoint)
                } catch {
                    return reconcileReadFailed(walletId: walletId, error: error)
                }
                let parentTx: PersistentTransaction
                if let existing = existingTx {
                    parentTx = existing
                } else {
                    // Stub row, exactly as `upsertUtxo` does: empty bytes read
                    // back as a miss on the persister-fallback decode path,
                    // and the real record overwrites every field when it
                    // arrives.
                    parentTx = PersistentTransaction(txid: row.txid, transactionData: Data())
                    backgroundContext.insert(parentTx)
                }
                let record = PersistentTxo(
                    transaction: parentTx,
                    vout: row.vout,
                    amount: row.amount,
                    address: row.address,
                    scriptPubKey: row.scriptPubKey,
                    height: row.height
                )
                record.account = account
                record.walletId = walletId
                record.isCoinbase = row.isCoinbase
                record.isConfirmed = true
                record.isInstantLocked = row.isInstantLocked
                record.isLocked = row.isLocked
                backgroundContext.insert(record)
                record.coreAddress = coreAddr
                applyPendingInputs(pendingRows, into: record, resolvedWalletId: walletId)
                if record.isSpent {
                    // A pending-input claim or a swept tombstone already
                    // covered this outpoint, so the drain wrote the row spent
                    // on the spot. That is not a repair of the divergence the
                    // engine reported — the engine holds the coin, the store
                    // now says spent, and nothing un-marks a spent row — so it
                    // is counted on its own for the operator to see.
                    counts.healedSpent += 1
                    healedSpentOutpoints.append(outpoint)
                    continue
                }
                counts.inserted += 1
                counts.insertedDuffs = counts.insertedDuffs.addingReportingOverflow(row.amount).0
                healedOutpoints.append(outpoint)
            }
            guard counts.inserted + counts.healedSpent == 0
                || reconcileSave(operation: "txo_reconcile_heal", walletId: walletId)
            else {
                return .failed
            }
            // Logged once the step saved, so a rolled-back step never claims
            // a row it did not write.
            healedOutpoints.forEach { logReconcileItem("healed", outpoint: $0, walletId: walletId) }
            healedSpentOutpoints.forEach { logReconcileItem("healed_spent", outpoint: $0, walletId: walletId) }
            return .done(counts)
        }
    }

    /// Classify pass, read half: the wallet's `isSpent == false` rows from
    /// `offset`, at most `limit`, each with the query the engine classifies
    /// it by. Rows without an account or a well-formed txid are counted in
    /// `unresolvedAccount` and not asked about: the engine could not check
    /// a claim the row does not make. The read is scoped to rows stamped
    /// with this wallet's id plus legacy rows stamped with none, so other
    /// wallets' rows never spend this run's page budget; a legacy row that
    /// resolves (through its account) to another wallet is read past
    /// (`fetched` counts it). The walk is an offset walk over that set,
    /// ordered by creation, because the outpoint key is not comparable in a
    /// SwiftData predicate; rows flipped by the apply half are this
    /// wallet's and leave the predicate, and nothing else here moves a row
    /// out of the set, so the caller advances by `fetched - flipped`.
    func reconcileUnspentTxoPage(
        walletId: Data,
        offset: Int,
        limit: Int,
        isCancelled: () -> Bool
    ) -> CoreTxoReconcileStep<CoreTxoStoreUnspentPage> {
        onQueue {
            guard !isCancelled() else { return .stopped }
            guard !inChangeset else { return .retryLater }
            // The empty id is captured, like `walletId`, rather than built
            // inside the predicate. It marks a row written before the
            // column existed; the post-filter below resolves it through its
            // account.
            let empty = Data()
            var descriptor = FetchDescriptor<PersistentTxo>(
                predicate: #Predicate<PersistentTxo> {
                    $0.isSpent == false && ($0.walletId == walletId || $0.walletId == empty)
                },
                sortBy: [SortDescriptor(\.createdAt)]
            )
            descriptor.fetchOffset = offset
            descriptor.fetchLimit = limit
            descriptor.relationshipKeyPathsForPrefetching = [\.account]
            let fetched: [PersistentTxo]
            do {
                fetched = try modelFetcher.fetch(descriptor, in: backgroundContext)
            } catch {
                SDKLogger.event(
                    "persistence_txo_reconcile_read_failed",
                    category: .persistence,
                    severity: .error,
                    fields: ["wallet_reference": .reference(walletId)],
                    error: error
                )
                return .failed
            }
            var rows: [CoreTxoStoreUnspentRow] = []
            var unresolvedAccount = 0
            for txo in fetched {
                guard Self.resolvedWalletId(of: txo) == walletId else { continue }
                let txid = txo.txid
                guard let account = txo.account,
                      let typeTag = UInt8(exactly: account.accountType),
                      txid.count == 32
                else {
                    unresolvedAccount += 1
                    continue
                }
                let key = CoreAccountKey(
                    typeTag: typeTag,
                    standardTag: account.standardTag,
                    index: account.accountIndex,
                    registrationIndex: account.registrationIndex,
                    keyClass: account.keyClass,
                    userIdentityId: account.userIdentityId,
                    friendIdentityId: account.friendIdentityId
                )
                rows.append(CoreTxoStoreUnspentRow(
                    outpoint: txo.outpoint,
                    amount: txo.amount,
                    query: CoreOutpointOwnershipQuery(
                        account: key,
                        txid: txid,
                        vout: txo.vout,
                        scriptPubKey: txo.scriptPubKey
                    )
                ))
            }
            return .done(CoreTxoStoreUnspentPage(
                rows: rows,
                fetched: fetched.count,
                hasMore: fetched.count == limit,
                unresolvedAccount: unresolvedAccount,
                generation: committedRoundGeneration
            ))
        }
    }

    /// Classify pass, write half: apply the engine's verdicts to the rows
    /// they were asked about. Only `knownUncredited` writes: the row is
    /// marked spent with no spender link (the spender may never have been
    /// recorded — rust-dashcore#992), any pending-input claims on it are
    /// dropped, and `isSpent` is monotonic so a row already spent is left
    /// alone. `unspent`, `unknown` and `notOwned` are counted, never acted
    /// on: absence of a coin from the engine proves nothing, and a spent
    /// row is never un-marked by anything here. A verdict is applied only
    /// against the store it was read from: the engine was asked off this
    /// queue, and a round committed since the rows were read
    /// (`expectedGeneration`) may have re-credited one of them, so then
    /// nothing is written and the caller classifies the page again. A round
    /// still open counts too: it may already have staged that re-credit, and
    /// the caller holds the engine's guard across this step, so it must not
    /// wait for the round to close — the guard is released and the page
    /// read again instead.
    ///
    /// `isCancelled` is checked here, on the queue, before anything is
    /// written, not only before the step was queued: a stopped run's guard
    /// may already be gone — shutdown moves the epoch, waits a bounded time
    /// for the run, and destroy then releases every guard the manager
    /// still holds — and a verdict written without its guard can retire a
    /// coin a fork just restored. A stopped run writes no verdict.
    func reconcileApplyEngineClasses(
        walletId: Data,
        rows: [CoreTxoStoreUnspentRow],
        classes: [CoreOutpointClass],
        expectedGeneration: UInt64,
        isCancelled: () -> Bool
    ) -> CoreTxoReconcileStep<CoreTxoFlipCounts> {
        onQueue {
            guard !isCancelled() else { return .stopped }
            guard !inChangeset, committedRoundGeneration == expectedGeneration else {
                var stale = CoreTxoFlipCounts()
                stale.staleGeneration = true
                return .done(stale)
            }
            var counts = CoreTxoFlipCounts()
            // Outpoints flipped, logged once the step saved.
            var flippedOutpoints: [Data] = []
            for (row, verdict) in zip(rows, classes) {
                switch verdict {
                case .unspent:
                    counts.unspent += 1
                case .unknown:
                    counts.unknown += 1
                case .notOwned:
                    counts.notOwned += 1
                case .knownUncredited:
                    let current: PersistentTxo?
                    do {
                        current = try fetchTxoRowChecked(outpoint: row.outpoint)
                    } catch {
                        return reconcileReadFailed(walletId: walletId, error: error)
                    }
                    guard let txo = current, !txo.isSpent else {
                        counts.stale += 1
                        continue
                    }
                    txo.isSpent = true
                    txo.lastUpdated = Date()
                    removePendingInputs(for: row.outpoint, of: walletId)
                    counts.flipped += 1
                    counts.flippedDuffs = counts.flippedDuffs.addingReportingOverflow(txo.amount).0
                    flippedOutpoints.append(row.outpoint)
                }
            }
            guard counts.flipped == 0 || reconcileSave(operation: "txo_reconcile_flip", walletId: walletId) else {
                return .failed
            }
            flippedOutpoints.forEach { logReconcileItem("flipped_spent", outpoint: $0, walletId: walletId) }
            return .done(counts)
        }
    }

    /// Non-creating lookup of the store's account row for an engine
    /// account key — the same tuple match `applyAccountChangeset` performs,
    /// minus the insert on miss. `nil` is a successful miss; a read that
    /// fails throws, so the caller can tell the two apart.
    private func findAccountRow(walletId: Data, key: CoreAccountKey) throws -> PersistentAccount? {
        let typeTag = UInt32(key.typeTag)
        let accountIndex = key.index
        let descriptor = FetchDescriptor<PersistentAccount>(
            predicate: #Predicate {
                $0.wallet.walletId == walletId
                    && $0.accountType == typeTag
                    && $0.accountIndex == accountIndex
            }
        )
        let rows = try modelFetcher.fetch(descriptor, in: backgroundContext)
        // A row that predates the identity columns carries `Data()` where
        // the engine projects 32 zero bytes; both mean "no identity".
        func identity(_ data: Data) -> Data {
            data.isEmpty ? Data(count: 32) : data
        }
        return rows.first { row in
            row.standardTag == key.standardTag
                && row.registrationIndex == key.registrationIndex
                && row.keyClass == key.keyClass
                && identity(row.userIdentityId) == identity(key.userIdentityId)
                && identity(row.friendIdentityId) == identity(key.friendIdentityId)
        }
    }

    /// One event per healed, healed-spent or flipped row: the action and
    /// keyed references only — never the outpoint, address or amount.
    private func logReconcileItem(_ action: String, outpoint: Data, walletId: Data) {
        SDKLogger.event(
            "persistence_txo_reconcile_item",
            category: .persistence,
            fields: [
                "action": .publicText(action),
                "outpoint_reference": .keyedReference(outpoint),
                "wallet_reference": .reference(walletId),
            ]
        )
    }

    /// A store read failed inside a reconcile step: log it, drop whatever
    /// the step had staged so the next Rust round starts on a clean
    /// context, and fail the step — the run stops and counts a store
    /// failure. A failed read is never a miss.
    private func reconcileReadFailed<T>(walletId: Data, error: Error) -> CoreTxoReconcileStep<T> {
        SDKLogger.event(
            "persistence_txo_reconcile_read_failed",
            category: .persistence,
            severity: .error,
            fields: ["wallet_reference": .reference(walletId)],
            error: error
        )
        backgroundContext.rollback()
        return .failed
    }

    /// Save one reconcile step's writes, or roll them back so the next
    /// Rust round starts on a clean context (`beginChangeset` runs a dirty
    /// round unindexed). Returns whether the save landed.
    private func reconcileSave(operation: String, walletId: Data) -> Bool {
        do {
            try backgroundContext.save()
            return true
        } catch {
            backgroundContext.rollback()
            SDKLogger.event(
                "persistence_txo_reconcile_save_failed",
                category: .persistence,
                severity: .error,
                fields: [
                    "operation": .publicText(operation),
                    "wallet_reference": .reference(walletId),
                ],
                error: error
            )
            return false
        }
    }
}

// MARK: - Chain forks

/// What Rust says becomes of the stored rows, copied out of `ChainForkPlanFFI`.
private struct ForkPlan {
    /// Transactions that go, stored or not.
    let removed: Set<Data>
    /// Transactions that stay as unconfirmed.
    let unconfirmed: Set<Data>
    /// Coins that become unspent, as `PersistentTxo.outpoint` keys.
    let unspent: Set<Data>

    init(_ ffi: ChainForkPlanFFI) {
        func txids(_ start: UnsafePointer<FFIByteTuple32>?, _ count: UInt) -> Set<Data> {
            Set(UnsafeBufferPointer(start: start, count: Int(count)).map(hashData))
        }
        removed = txids(ffi.removed_txids, ffi.removed_txids_count)
        unconfirmed = txids(ffi.unconfirmed_txids, ffi.unconfirmed_txids_count)
        unspent = outpointKeys(ffi.unspent_outpoints, ffi.unspent_outpoints_count)
    }
}

private func outpointKeys(_ start: UnsafePointer<OutPointFFI>?, _ count: UInt) -> Set<Data> {
    Set(UnsafeBufferPointer(start: start, count: Int(count)).map {
        PersistentTxo.makeOutpoint(txid: hashData($0.txid), vout: $0.vout)
    })
}

extension PlatformWalletPersistenceHandler {
    /// The rows a fork writes to. All are read before the first write: a failed
    /// read then finds nothing staged, and a store fetch cannot refresh a staged
    /// write away (see `roundIndex`).
    private struct ForkRows {
        var removed: [PersistentTransaction] = []
        var unconfirmed: [PersistentTransaction] = []
        /// This wallet's holds on coins that were never funded, and its
        /// detached claims.
        var unlinked: [PersistentPendingInput] = []
        /// This wallet's coins a sweep holds as spent.
        var heldCoins: [PersistentTxo] = []
        /// This wallet's coins that become unspent.
        var unspent: [PersistentTxo] = []
        /// The payments this wallet's identities have stored for a transaction
        /// that goes.
        var payments: [PersistentDashpayPayment] = []
        /// How far each wallet is synced.
        var syncedHeights: [Data: UInt32] = [:]
    }

    /// Follow a fork as `PersistChainTruncationFn` describes: hand Rust the
    /// stored rows, and write the plan it makes of them.
    ///
    /// Several wallets can share a transaction's row, and each follows the
    /// fork in a round of its own. So only this wallet's part in it goes: its
    /// coins, spend links, pending inputs, accounting and the involvement of
    /// its accounts. The row goes with the last part.
    ///
    /// Stages only; the round's `endChangeset` commits or rolls back.
    func followChainFork(
        walletId: Data, truncation: ChainTruncationFFI, planner: OpaquePointer
    ) throws {
        try onQueue {
            guard let wallet = try fetchWalletRecord(walletId: walletId) else {
                // A deleted wallet took its rows along.
                _ = try Self.planFork(
                    planner, walletId: walletId, replaced: [], spenders: [], locks: [], linkedCoins: [:]
                )
                return
            }
            let fork = truncation.height
            let locks = try finalizedAssetLockFundingTxids()
            let replaced = try transactions(of: walletId, above: fork)
            let restored = try coins(
                of: walletId,
                at: outpointKeys(truncation.restored_outpoints, truncation.restored_outpoints_count)
            )
            var linkedCoins: [Data: [Data]] = [:]
            for coin in restored {
                guard let spender = coin.spendingTransaction else { continue }
                linkedCoins[spender.txid, default: []].append(coin.outpoint)
            }
            let plan = try Self.planFork(
                planner,
                walletId: walletId,
                replaced: replaced,
                // Any of them can claim a restored coin that links another one.
                spenders: truncation.restored_outpoints_count == 0 ? [] : storedTransactions(),
                locks: locks,
                linkedCoins: linkedCoins
            )
            let rows = try readForkRows(
                walletId: walletId, plan: plan, replaced: replaced, restored: restored
            )

            for row in rows.removed {
                removePart(
                    of: walletId, in: row, removed: plan.removed, fork: fork,
                    syncedHeights: rows.syncedHeights, locks: locks
                )
            }
            for row in rows.unconfirmed {
                Self.takeOutOfItsBlock(row, context: TransactionContextType.instantSend.rawValue)
                for coin in row.outputs where Self.resolvedWalletId(of: coin) == walletId {
                    coin.isConfirmed = false
                    coin.isInstantLocked = true
                    coin.height = 0
                    coin.lastUpdated = Date()
                }
            }

            // A hold goes with the transaction it was held for. A coin that is
            // there stays spent without it, unless the wallet has it back.
            for coin in rows.heldCoins where !coin.isDeleted {
                guard let winner = coin.supersededByTxid, plan.removed.contains(winner) else { continue }
                coin.supersededByTxid = nil
                coin.lastUpdated = Date()
            }
            for coin in rows.unspent where !coin.isDeleted && coin.isSpent {
                coin.isSpent = false
                coin.supersededByTxid = nil
                coin.lastUpdated = Date()
            }
            for pending in rows.unlinked
            where plan.removed.contains(pending.spendingTxid) || plan.unspent.contains(pending.outpoint) {
                backgroundContext.delete(pending)
            }

            for payment in rows.payments {
                let status = platform_wallet_dashpay_payment_status_after_fork(
                    payment.directionRaw, payment.statusRaw
                )
                guard status != payment.statusRaw else { continue }
                payment.statusRaw = status
                payment.lastUpdated = Date()
            }

            // Zero is a height that was never stored, and stays one.
            if wallet.syncedHeight > fork {
                wallet.syncedHeight = fork
                wallet.lastUpdated = Date()
            }
        }
    }

    /// Ask Rust for the plan. The rows are copied into three flat buffers the
    /// C rows point into.
    private static func planFork(
        _ planner: OpaquePointer,
        walletId: Data,
        replaced: [PersistentTransaction],
        spenders: [PersistentTransaction],
        locks: Set<Data>,
        linkedCoins: [Data: [Data]]
    ) throws -> ForkPlan {
        let replacedRows = replaced.map { row in
            var ffi = ReplacedTransactionFFI()
            copyBytes(row.txid, into: &ffi.txid)
            ffi.has_instant_lock = hasInstantLock(row)
            ffi.funds_locked_asset_lock = locks.contains(row.txid)
            return ffi
        }

        var bytes = Data()
        var coins: [OutPointFFI] = []
        var spenderRows: [StoredSpenderFFI] = []
        spenderRows.reserveCapacity(spenders.count)
        for row in spenders {
            var ffi = StoredSpenderFFI()
            copyBytes(row.txid, into: &ffi.txid)
            ffi.context = row.context
            ffi.block_height = row.blockHeight
            ffi.wallet_has_part = hasRecord(of: row, by: walletId)
            ffi.has_instant_lock = hasInstantLock(row)
            ffi.funds_locked_asset_lock = locks.contains(row.txid)
            for outpoint in linkedCoins[row.txid] ?? [] {
                coins.append(outPointFFI(outpoint))
                ffi.linked_coins_count += 1
            }
            bytes.append(row.transactionData)
            ffi.tx_bytes_len = UInt(row.transactionData.count)
            spenderRows.append(ffi)
        }

        return try bytes.withUnsafeBytes { bytes in
            try coins.withUnsafeBufferPointer { coins in
                var nextByte = bytes.bindMemory(to: UInt8.self).baseAddress
                var nextCoin = coins.baseAddress
                for index in spenderRows.indices {
                    spenderRows[index].tx_bytes = nextByte
                    spenderRows[index].linked_coins = nextCoin
                    nextByte = nextByte.map { $0 + Int(spenderRows[index].tx_bytes_len) }
                    nextCoin = nextCoin.map { $0 + Int(spenderRows[index].linked_coins_count) }
                }
                var plan = ChainForkPlanFFI()
                try platform_wallet_plan_chain_fork(
                    planner,
                    replacedRows, UInt(replacedRows.count),
                    spenderRows, UInt(spenderRows.count),
                    &plan
                ).check()
                return ForkPlan(plan)
            }
        }
    }

    private func readForkRows(
        walletId: Data, plan: ForkPlan,
        replaced: [PersistentTransaction], restored: [PersistentTxo]
    ) throws -> ForkRows {
        var rows = ForkRows()
        rows.unconfirmed = replaced.filter { plan.unconfirmed.contains($0.txid) }
        rows.removed = replaced.filter { plan.removed.contains($0.txid) }
        // One the wallet named need not be in a block here.
        let unread = plan.removed.subtracting(rows.removed.map(\.txid))
        for txids in Self.chunked(Array(unread)) {
            rows.removed += try modelFetcher.fetch(
                FetchDescriptor<PersistentTransaction>(predicate: #Predicate { txids.contains($0.txid) }),
                in: backgroundContext
            )
        }

        rows.unlinked = try fetchUnlinkedPendingInputs(walletId: walletId)
        rows.heldCoins = try modelFetcher.fetch(
            FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.supersededByTxid != nil }),
            in: backgroundContext
        ).filter { Self.resolvedWalletId(of: $0) == walletId }
        rows.unspent = restored.filter { plan.unspent.contains($0.outpoint) }

        // `PersistentDashpayPayment.txid` is the display hex Rust keys them by.
        for txids in Self.chunked(plan.removed.map { Data($0.reversed()).toHexString() }) {
            rows.payments += try modelFetcher.fetch(
                FetchDescriptor<PersistentDashpayPayment>(predicate: #Predicate { txids.contains($0.txid) }),
                in: backgroundContext
            ).filter { $0.owner.wallet?.walletId == walletId }
        }

        for wallet in try modelFetcher.fetch(
            FetchDescriptor<PersistentWallet>(), in: backgroundContext
        ) {
            rows.syncedHeights[wallet.walletId] = wallet.syncedHeight
        }
        return rows
    }

    /// This wallet's coins among `outpoints`.
    private func coins(of walletId: Data, at outpoints: Set<Data>) throws -> [PersistentTxo] {
        try Self.chunked(Array(outpoints)).flatMap { outpoints in
            try modelFetcher.fetch(
                FetchDescriptor<PersistentTxo>(predicate: #Predicate { outpoints.contains($0.outpoint) }),
                in: backgroundContext
            )
        }.filter { Self.resolvedWalletId(of: $0) == walletId }
    }

    /// Every stored transaction, with the relationships its lock and the
    /// wallets with a part in it are read from.
    private func storedTransactions() throws -> [PersistentTransaction] {
        var descriptor = FetchDescriptor<PersistentTransaction>()
        descriptor.relationshipKeyPathsForPrefetching = [
            \.outputs, \.inputs, \.pendingInputs, \.involvedAccounts, \.walletAccounting,
        ]
        return try modelFetcher.fetch(descriptor, in: backgroundContext)
    }

    /// The transactions the store has above `fork` from `walletId`. One that only
    /// links a coin of the wallet is another wallet's to remove.
    private func transactions(of walletId: Data, above fork: UInt32) throws -> [PersistentTransaction] {
        let mined = FetchDescriptor<PersistentTransaction>(predicate: #Predicate { $0.blockHeight > fork })
        var rows = try modelFetcher.fetch(mined, in: backgroundContext)
            .filter { Self.hasRecord(of: $0, by: walletId) }
        // A row without a block can have coins of this wallet in one: a stub
        // whose transaction never followed, or a shared row another wallet's
        // fork took out of its block first.
        var seen = Set(rows.map(\.txid))
        let coins = FetchDescriptor<PersistentTxo>(predicate: #Predicate { $0.height > fork })
        for coin in try modelFetcher.fetch(coins, in: backgroundContext)
        where Self.resolvedWalletId(of: coin) == walletId {
            guard let row = coin.transaction, row.blockHeight == 0,
                  seen.insert(row.txid).inserted
            else { continue }
            rows.append(row)
        }
        return rows
    }

    /// The wallets with a part in the shared `row`. `nil` stands for one the
    /// store cannot name.
    private static func wallets(withAPartIn row: PersistentTransaction) -> Set<Data?> {
        var wallets = Set<Data?>()
        for coin in row.outputs + row.inputs where !coin.isDeleted {
            wallets.insert(resolvedWalletId(of: coin))
        }
        for pending in row.pendingInputs where !pending.isDeleted {
            wallets.insert(pending.walletId)
        }
        for account in row.involvedAccounts {
            wallets.insert(walletId(of: account))
        }
        for accounting in row.walletAccounting where !accounting.isDeleted {
            wallets.insert(accounting.walletId)
        }
        return wallets
    }

    /// Whether the shared `row` holds something `walletId` itself recorded, so
    /// that a fork of that wallet takes it away. A spend link alone is no such
    /// thing: any wallet's record links every stored coin it spends, and the
    /// accounting backfill writes a row for every link. A row from before
    /// accounts were recorded on it names none, and has only those two.
    private static func hasRecord(of row: PersistentTransaction, by walletId: Data) -> Bool {
        row.involvedAccounts.contains { Self.walletId(of: $0) == walletId }
            || row.outputs.contains { !$0.isDeleted && resolvedWalletId(of: $0) == walletId }
            || row.pendingInputs.contains { !$0.isDeleted && $0.walletId == walletId }
            || row.involvedAccounts.isEmpty
                && (row.inputs.contains { !$0.isDeleted && resolvedWalletId(of: $0) == walletId }
                    || row.walletAccounting.contains { !$0.isDeleted && $0.walletId == walletId })
    }

    /// The wallets that recorded the shared `row` themselves.
    private static func recorders(of row: PersistentTransaction) -> Set<Data> {
        Set(wallets(withAPartIn: row).compactMap { $0 }.filter { hasRecord(of: row, by: $0) })
    }

    /// Read through an Optional, as in `resolvedWalletId(of:)`.
    private static func walletId(of account: PersistentAccount) -> Data? {
        let wallet: PersistentWallet? = account.wallet
        return wallet?.walletId
    }

    /// Whether the store holds a mark of an InstantSend lock of `row`: the row
    /// itself while it is unconfirmed, and its coins for good.
    private static func hasInstantLock(_ row: PersistentTransaction) -> Bool {
        row.context == TransactionContextType.instantSend.rawValue
            || row.outputs.contains(where: \.isInstantLocked)
    }

    /// Take `walletId`'s part out of the removed transaction `row`, and the
    /// row with it when no other wallet has a part in it.
    private func removePart(
        of walletId: Data, in row: PersistentTransaction, removed: Set<Data>, fork: UInt32,
        syncedHeights: [Data: UInt32], locks: Set<Data>
    ) {
        // Read before the coins go, which can carry the only mark of the lock.
        let locked = Self.hasInstantLock(row)
        let others = Self.wallets(withAPartIn: row).subtracting([walletId])
        // Only a wallet's own record makes a fork of that wallet reach the row.
        let height = others.compactMap { other in
            other.flatMap { Self.hasRecord(of: row, by: $0) ? syncedHeights[$0] : nil }
        }.max() ?? 0

        for coin in Array(row.outputs) where Self.resolvedWalletId(of: coin) == walletId {
            // A kept transaction that spends the coin still does when the coin
            // is mined again. So every wallet that recorded it gets the claim
            // that recording it without the coin would have left. Somebody did:
            // a row that names no account counts its links.
            if let spender = coin.spendingTransaction, !removed.contains(spender.txid) {
                for recorder in Self.recorders(of: spender)
                where !spender.pendingInputs.contains(where: {
                    !$0.isDeleted && $0.outpoint == coin.outpoint && $0.walletId == recorder
                }) {
                    backgroundContext.insert(PersistentPendingInput(
                        outpoint: coin.outpoint,
                        inputIndex: coin.spendingInputIndex ?? 0,
                        spendingTxid: spender.txid,
                        spendingTransaction: spender,
                        walletId: recorder
                    ))
                }
            }
            backgroundContext.delete(coin)
        }
        for coin in Array(row.inputs)
        where !coin.isDeleted && Self.resolvedWalletId(of: coin) == walletId {
            coin.spendingTransaction = nil
            coin.spendingInputIndex = nil
            // An unconfirmed spend is only a link. Without the link the coin
            // would read unspent, which only the wallet can say.
            coin.isSpent = true
            coin.lastUpdated = Date()
        }
        for pending in Array(row.pendingInputs) where pending.walletId == walletId {
            backgroundContext.delete(pending)
        }
        for accounting in Array(row.walletAccounting) where accounting.walletId == walletId {
            backgroundContext.delete(accounting)
        }
        row.involvedAccounts.removeAll { Self.walletId(of: $0) == walletId }

        if others.isEmpty {
            backgroundContext.delete(row)
        } else if !platform_wallet_shared_transaction_keeps_block(
            row.context, row.blockHeight, fork, height
        ) {
            // The block is gone for everyone, so the row says what it says to
            // a wallet without a part.
            let left = platform_wallet_shared_transaction_context(
                row.context, false, locked, locks.contains(row.txid)
            )
            Self.takeOutOfItsBlock(row, context: left.context)
            // The coins it spent for the others were marked by that block. An
            // unconfirmed spend is only a link.
            for coin in row.inputs
            where !left.settled && !coin.isDeleted && coin.supersededByTxid == nil
                && Self.resolvedWalletId(of: coin) != walletId {
                coin.isSpent = false
                coin.lastUpdated = Date()
            }
        }
    }

    /// Store `row` as unconfirmed in `context`.
    private static func takeOutOfItsBlock(_ row: PersistentTransaction, context: UInt32) {
        row.context = context
        row.blockHeight = 0
        row.blockHash = nil
        row.blockTimestamp = 0
        row.blockPosition = 0
        row.hasBlockPosition = false
        row.lastUpdated = Date()
    }
}

private func outPointFFI(_ outpoint: Data) -> OutPointFFI {
    var ffi = OutPointFFI()
    copyBytes(outpoint.prefix(32), into: &ffi.txid)
    ffi.vout = outpoint.suffix(4).reversed().reduce(0) { $0 << 8 | UInt32($1) }
    return ffi
}

/// C shim for the extension's `on_persist_chain_truncation_fn`.
///
/// Every failure is reported as one that will not pass. Rust offers a fork it
/// may still place every second and holds back every later wallet event until
/// then, and nothing SwiftData throws says that the next try can succeed.
private func persistChainTruncationCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    truncation: UnsafePointer<ChainTruncationFFI>?,
    planner: OpaquePointer?
) -> Int32 {
    guard let context, let walletIdPtr, let truncation, let planner else { return 1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    do {
        try handler.followChainFork(
            walletId: walletId, truncation: truncation.pointee, planner: planner
        )
        return 0
    } catch {
        SDKLogger.event(
            "persistence_chain_truncation_failed",
            category: .persistence,
            severity: .error,
            fields: [
                "height": .integer(Int64(truncation.pointee.height)),
                "wallet_reference": .reference(walletId),
            ],
            error: error
        )
        return 1
    }
}

/// C shim for the extension's `on_persist_wallet_changeset_instant_locks_fn`.
private func persistWalletChangesetInstantLocksCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    txids: UnsafePointer<FFIByteTuple32>?,
    count: UInt
) -> Int32 {
    guard let context, let walletIdPtr else { return 1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let walletId = Data(bytes: walletIdPtr, count: 32)
    do {
        try handler.persistWalletChangesetInstantLocks(
            walletId: walletId,
            txids: UnsafeBufferPointer(start: txids, count: Int(count)).map(hashData)
        )
        return 0
    } catch {
        SDKLogger.event(
            "persistence_instant_locks_failed",
            category: .persistence,
            severity: .error,
            fields: ["wallet_reference": .reference(walletId)],
            error: error
        )
        return 1
    }
}

/// C shim for the extension's `on_persist_transaction_accounting_fn`.
private func persistTransactionAccountingCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    rows: UnsafePointer<TransactionAccountingFFI>?,
    count: UInt
) -> Int32 {
    guard let context, let walletIdPtr else { return 0 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    return handler.persistTransactionAccounting(
        walletId: Data(bytes: walletIdPtr, count: 32), rows: rows, count: count
    ) ? 0 : 1
}

/// C shim for `on_load_core_history_for_accounting_fn`. Hands Rust a loaned
/// array released by the free shim below.
private func loadCoreHistoryForAccountingCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?,
    outBackfilled: UnsafeMutablePointer<Bool>?,
    outRows: UnsafeMutablePointer<UnsafePointer<CoreHistoryTransactionFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context, let walletIdPtr, let outBackfilled, let outRows, let outCount else { return 1 }
    outBackfilled.pointee = false
    outRows.pointee = nil
    outCount.pointee = 0
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let (backfilled, rows, count, errored) = handler.loadCoreHistoryForAccounting(
        walletId: Data(bytes: walletIdPtr, count: 32)
    )
    outBackfilled.pointee = backfilled
    outRows.pointee = rows
    outCount.pointee = UInt(count)
    return errored ? 1 : 0
}

/// C shim for `on_persist_core_history_accounted_fn`.
private func persistCoreHistoryAccountedCallback(
    context: UnsafeMutableRawPointer?,
    walletIdPtr: UnsafePointer<UInt8>?
) -> Int32 {
    guard let context, let walletIdPtr else { return 1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    return handler.persistCoreHistoryAccounted(walletId: Data(bytes: walletIdPtr, count: 32)) ? 0 : 1
}

/// C shim for `on_load_core_history_for_accounting_free_fn`.
private func loadCoreHistoryForAccountingFreeCallback(
    context: UnsafeMutableRawPointer?,
    rows: UnsafePointer<CoreHistoryTransactionFFI>?,
    _ count: UInt
) {
    guard let context else { return }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    handler.loadCoreHistoryForAccountingFree(rows: rows.map(UnsafeRawPointer.init))
}

private func persistAssetLockOperationIdCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    outPoint: UnsafePointer<UInt8>?, operationId: UnsafePointer<UInt8>?
) -> Int32 {
    guard let context, let walletId, let outPoint, let operationId else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        try handler.persistAssetLockOperationId(
            walletId: Data(bytes: walletId, count: 32), outPoint: Data(bytes: outPoint, count: 36),
            operationId: Data(bytes: operationId, count: 16))
        return 0
    } catch { return -1 }
}

private func loadAssetLockOperationIdCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?, outPoint: UnsafePointer<UInt8>?,
    outFound: UnsafeMutablePointer<Bool>?, outOperationId: UnsafeMutablePointer<UInt8>?
) -> Int32 {
    guard let context, let walletId, let outPoint, let outFound, let outOperationId else { return -1 }
    outFound.pointee = false
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        if let operationId = try handler.loadAssetLockOperationId(
            walletId: Data(bytes: walletId, count: 32), outPoint: Data(bytes: outPoint, count: 36)) {
            operationId.copyBytes(to: outOperationId, count: 16)
            outFound.pointee = true
        }
        return 0
    } catch { return -1 }
}

private func persistAssetLockShieldedRecipientCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    outPoint: UnsafePointer<UInt8>?, recipientRaw43: UnsafePointer<UInt8>?
) -> Int32 {
    guard let context, let walletId, let outPoint, let recipientRaw43 else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        try handler.persistAssetLockShieldedRecipient(
            walletId: Data(bytes: walletId, count: 32), outPoint: Data(bytes: outPoint, count: 36),
            recipientRaw43: Data(bytes: recipientRaw43, count: 43))
        return 0
    } catch { return -1 }
}

private func loadAssetLockShieldedRecipientCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?, outPoint: UnsafePointer<UInt8>?,
    outFound: UnsafeMutablePointer<Bool>?, outRecipientRaw43: UnsafeMutablePointer<UInt8>?
) -> Int32 {
    guard let context, let walletId, let outPoint, let outFound, let outRecipientRaw43 else { return -1 }
    outFound.pointee = false
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        if let recipient = try handler.loadAssetLockShieldedRecipient(
            walletId: Data(bytes: walletId, count: 32), outPoint: Data(bytes: outPoint, count: 36)) {
            recipient.copyBytes(to: outRecipientRaw43, count: 43)
            outFound.pointee = true
        }
        return 0
    } catch { return -1 }
}

private func persistAssetLockIdentityRecipientCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    outPoint: UnsafePointer<UInt8>?, identityId: UnsafePointer<UInt8>?
) -> Int32 {
    guard let context, let walletId, let outPoint, let identityId else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        try handler.persistAssetLockIdentityRecipient(
            walletId: Data(bytes: walletId, count: 32), outPoint: Data(bytes: outPoint, count: 36),
            identityId: Data(bytes: identityId, count: 32))
        return 0
    } catch let error as AssetLockPersistenceError {
        return error.recipientRC
    } catch { return -1 }
}

private func loadAssetLockIdentityRecipientCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?, outPoint: UnsafePointer<UInt8>?,
    outFound: UnsafeMutablePointer<Bool>?, outIdentityId: UnsafeMutablePointer<UInt8>?
) -> Int32 {
    guard let context, let walletId, let outPoint, let outFound, let outIdentityId else { return -1 }
    outFound.pointee = false
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        if let identityId = try handler.loadAssetLockIdentityRecipient(
            walletId: Data(bytes: walletId, count: 32), outPoint: Data(bytes: outPoint, count: 36)) {
            identityId.copyBytes(to: outIdentityId, count: 32)
            outFound.pointee = true
        }
        return 0
    } catch { return -1 }
}

private func persistAssetLockPlatformAddressRecipientsCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    outPoint: UnsafePointer<UInt8>?, recipients: UnsafePointer<UInt8>?, recipientsLen: UInt
) -> Int32 {
    guard let context, let walletId, let outPoint, let recipients else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        try handler.persistAssetLockPlatformAddressRecipients(
            walletId: Data(bytes: walletId, count: 32), outPoint: Data(bytes: outPoint, count: 36),
            recipients: Data(bytes: recipients, count: Int(recipientsLen)))
        return 0
    } catch let error as AssetLockPersistenceError {
        return error.recipientRC
    } catch { return -1 }
}

private func loadAssetLockPlatformAddressRecipientsCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?, outPoint: UnsafePointer<UInt8>?,
    outFound: UnsafeMutablePointer<Bool>?, outRecipients: UnsafeMutablePointer<UInt8>?, recipientsCapacity: UInt,
    outRecipientsLen: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context, let walletId, let outPoint, let outFound, let outRecipients, let outRecipientsLen else {
        return -1
    }
    outFound.pointee = false
    outRecipientsLen.pointee = 0
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        if let recipients = try handler.loadAssetLockPlatformAddressRecipients(
            walletId: Data(bytes: walletId, count: 32), outPoint: Data(bytes: outPoint, count: 36)) {
            guard recipients.count <= Int(recipientsCapacity) else { return -1 }
            recipients.copyBytes(to: outRecipients, count: recipients.count)
            outRecipientsLen.pointee = UInt(recipients.count)
            outFound.pointee = true
        }
        return 0
    } catch { return -1 }
}

private func persistIdentityBalanceBlockTimeCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    identityId: UnsafePointer<UInt8>?, blockTime: UnsafePointer<BlockTime>?
) -> Int32 {
    guard let context, let walletId, let identityId else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        try handler.persistIdentityBalanceBlockTime(
            walletId: Data(bytes: walletId, count: 32), identityId: Data(bytes: identityId, count: 32),
            blockTime: blockTime?.pointee)
        return 0
    } catch { return -1 }
}

/// C shim for `on_persist_private_contact_scan_state_fn`. Copies every row
/// before calling the handler, so Rust can drop its arrays on return.
private func persistPrivateContactScanStateCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    positions: UnsafePointer<PrivateContactRequestsPositionFFI>?, positionsCount: UInt,
    addresses: UnsafePointer<PrivateShieldedAddressFFI>?, addressesCount: UInt,
    removedAddresses: UnsafePointer<ContactRequestRemovalFFI>?, removedAddressesCount: UInt,
    clearedIdentities: UnsafePointer<FFIByteTuple32>?, clearedIdentitiesCount: UInt
) -> Int32 {
    guard let context, let walletId else { return -1 }
    func rows<T>(_ pointer: UnsafePointer<T>?, _ count: UInt) -> UnsafeBufferPointer<T>? {
        guard count > 0 else { return UnsafeBufferPointer(start: nil, count: 0) }
        guard let pointer else { return nil }
        return UnsafeBufferPointer(start: pointer, count: Int(count))
    }
    guard let positionRows = rows(positions, positionsCount),
          let addressRows = rows(addresses, addressesCount),
          let removedRows = rows(removedAddresses, removedAddressesCount),
          let clearedRows = rows(clearedIdentities, clearedIdentitiesCount) else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        try handler.persistPrivateContactScanState(
            walletId: Data(bytes: walletId, count: 32),
            positions: positionRows.map {
                .init(identityId: dataFromTuple32($0.identity_id), position: $0.position,
                      keyFingerprint: dataFromTuple32($0.key_fingerprint),
                      privatePaymentsUnresolved: $0.private_payments_unresolved)
            },
            addresses: addressRows.map {
                var address = $0.address
                return .init(ownerId: dataFromTuple32($0.owner_id), contactId: dataFromTuple32($0.contact_id),
                             address: Swift.withUnsafeBytes(of: &address) { Data($0) })
            },
            removedAddresses: removedRows.map {
                .init(ownerId: dataFromTuple32($0.owner_id), contactId: dataFromTuple32($0.contact_id))
            },
            clearedIdentities: clearedRows.map { dataFromTuple32($0) })
        return 0
    } catch { return -1 }
}

/// C shim for `on_load_private_contact_scan_state_fn`. Hands Rust two
/// arrays of flat rows, released by the free shim below. A stored row whose
/// bytes have the wrong length cannot cross the ABI: the load fails, as for
/// an unreadable store, rather than handing back the rest without it.
private func loadPrivateContactScanStateCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    outPositions: UnsafeMutablePointer<UnsafePointer<PrivateContactRequestsPositionFFI>?>?,
    outPositionsCount: UnsafeMutablePointer<UInt>?,
    outAddresses: UnsafeMutablePointer<UnsafePointer<PrivateShieldedAddressFFI>?>?,
    outAddressesCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context, let walletId, let outPositions, let outPositionsCount,
          let outAddresses, let outAddressesCount else { return -1 }
    outPositions.pointee = nil
    outPositionsCount.pointee = 0
    outAddresses.pointee = nil
    outAddressesCount.pointee = 0
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let stored: (positions: [PlatformWalletPersistenceHandler.PrivateContactRequestsPositionRow],
                 addresses: [PlatformWalletPersistenceHandler.PrivateShieldedAddressRow])
    do {
        stored = try handler.loadPrivateContactScanState(walletId: Data(bytes: walletId, count: 32))
    } catch { return -1 }
    // Every row is checked before either output is allocated.
    guard stored.positions.allSatisfy({ $0.identityId.count == 32 && $0.keyFingerprint.count == 32 }),
          stored.addresses.allSatisfy({
              $0.ownerId.count == 32 && $0.contactId.count == 32 && $0.address.count == 43
          }) else { return -1 }
    let positions = stored.positions
    let addresses = stored.addresses
    if !positions.isEmpty {
        let buffer = UnsafeMutablePointer<PrivateContactRequestsPositionFFI>.allocate(capacity: positions.count)
        for (index, row) in positions.enumerated() {
            var entry = PrivateContactRequestsPositionFFI()
            Swift.withUnsafeMutableBytes(of: &entry.identity_id) { _ = row.identityId.copyBytes(to: $0) }
            entry.position = row.position
            Swift.withUnsafeMutableBytes(of: &entry.key_fingerprint) { _ = row.keyFingerprint.copyBytes(to: $0) }
            entry.private_payments_unresolved = row.privatePaymentsUnresolved
            (buffer + index).initialize(to: entry)
        }
        outPositions.pointee = UnsafePointer(buffer)
        outPositionsCount.pointee = UInt(positions.count)
    }
    if !addresses.isEmpty {
        let buffer = UnsafeMutablePointer<PrivateShieldedAddressFFI>.allocate(capacity: addresses.count)
        for (index, row) in addresses.enumerated() {
            var entry = PrivateShieldedAddressFFI()
            Swift.withUnsafeMutableBytes(of: &entry.owner_id) { _ = row.ownerId.copyBytes(to: $0) }
            Swift.withUnsafeMutableBytes(of: &entry.contact_id) { _ = row.contactId.copyBytes(to: $0) }
            Swift.withUnsafeMutableBytes(of: &entry.address) { _ = row.address.copyBytes(to: $0) }
            (buffer + index).initialize(to: entry)
        }
        outAddresses.pointee = UnsafePointer(buffer)
        outAddressesCount.pointee = UInt(addresses.count)
    }
    return 0
}

/// C shim for `on_load_private_contact_scan_state_free_fn`: the rows are
/// flat, so releasing the two arrays is all there is to it.
private func loadPrivateContactScanStateFreeCallback(
    context: UnsafeMutableRawPointer?,
    positions: UnsafePointer<PrivateContactRequestsPositionFFI>?, positionsCount: UInt,
    addresses: UnsafePointer<PrivateShieldedAddressFFI>?, addressesCount: UInt
) {
    if let positions {
        let buffer = UnsafeMutablePointer(mutating: positions)
        buffer.deinitialize(count: Int(positionsCount))
        buffer.deallocate()
    }
    if let addresses {
        let buffer = UnsafeMutablePointer(mutating: addresses)
        buffer.deinitialize(count: Int(addressesCount))
        buffer.deallocate()
    }
}

/// C shim for `on_load_private_contact_scan_state_wallets_fn`: the ids of
/// the wallets the handler keeps scan state for, as one array of 32-byte ids
/// released by the free shim below. A stored id that is not 32 bytes cannot
/// cross: the load fails, as for an unreadable store.
private func loadPrivateContactScanStateWalletsCallback(
    context: UnsafeMutableRawPointer?,
    outWalletIds: UnsafeMutablePointer<UnsafePointer<FFIByteTuple32>?>?,
    outWalletIdsCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context, let outWalletIds, let outWalletIdsCount else { return -1 }
    outWalletIds.pointee = nil
    outWalletIdsCount.pointee = 0
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let ids: [Data]
    do {
        ids = try handler.loadPrivateContactScanStateWalletIds()
    } catch { return -1 }
    guard ids.allSatisfy({ $0.count == 32 }) else { return -1 }
    guard !ids.isEmpty else { return 0 }
    let buffer = UnsafeMutablePointer<FFIByteTuple32>.allocate(capacity: ids.count)
    for (index, id) in ids.enumerated() {
        var tuple: FFIByteTuple32 = (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                                     0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
        Swift.withUnsafeMutableBytes(of: &tuple) { _ = id.copyBytes(to: $0) }
        (buffer + index).initialize(to: tuple)
    }
    outWalletIds.pointee = UnsafePointer(buffer)
    outWalletIdsCount.pointee = UInt(ids.count)
    return 0
}

/// C shim for `on_load_private_contact_scan_state_wallets_free_fn`.
private func loadPrivateContactScanStateWalletsFreeCallback(
    context: UnsafeMutableRawPointer?,
    walletIds: UnsafePointer<FFIByteTuple32>?, walletIdsCount: UInt
) {
    guard let walletIds else { return }
    let buffer = UnsafeMutablePointer(mutating: walletIds)
    buffer.deinitialize(count: Int(walletIdsCount))
    buffer.deallocate()
}

private func loadIdentityBalanceBlockTimeCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?, identityId: UnsafePointer<UInt8>?,
    outFound: UnsafeMutablePointer<Bool>?, outBlockTime: UnsafeMutablePointer<BlockTime>?
) -> Int32 {
    guard let context, let walletId, let identityId, let outFound, let outBlockTime else { return -1 }
    outFound.pointee = false
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    do {
        if let stamp = try handler.loadIdentityBalanceBlockTime(
            walletId: Data(bytes: walletId, count: 32), identityId: Data(bytes: identityId, count: 32)) {
            outBlockTime.pointee = stamp
            outFound.pointee = true
        }
        return 0
    } catch { return -1 }
}

/// C shim for `on_reset_account_address_pools_fn`. Each spec names an
/// account only (no xpub); the keys are copied out before the handler runs.
private func resetAccountAddressPoolsCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    specs: UnsafePointer<AccountSpecFFI>?, count: UInt
) -> Int32 {
    guard let context, let walletId else { return -1 }
    guard count == 0 || specs != nil else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let keys = UnsafeBufferPointer(start: specs, count: Int(count)).map { spec in
        PlatformWalletPersistenceHandler.AccountLookupKey(
            typeTag: UInt32(spec.type_tag),
            index: spec.index,
            standardTag: spec.standard_tag,
            registrationIndex: spec.registration_index,
            keyClass: spec.key_class,
            userIdentityId: withUnsafeBytes(of: spec.user_identity_id) { Data($0) },
            friendIdentityId: withUnsafeBytes(of: spec.friend_identity_id) { Data($0) }
        )
    }
    do {
        try handler.resetAccountAddressPools(walletId: Data(bytes: walletId, count: 32), keys: keys)
        return 0
    } catch { return -1 }
}

/// C shim for `on_persist_wallet_changeset_outpoint_locks_fn`. Copies every
/// entry before calling the handler, so Rust can drop its array on return.
/// A non-zero return fails the round.
private func persistWalletChangesetOutpointLocksCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    locks: UnsafePointer<OutpointLockFFI>?, locksCount: UInt
) -> Int32 {
    guard let context, let walletId else { return -1 }
    guard locksCount == 0 || locks != nil else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let changes = UnsafeBufferPointer(start: locks, count: Int(locksCount)).map {
        PlatformWalletPersistenceHandler.OutpointLockChange(
            outpoint: PersistentTxo.makeOutpoint(txid: hashData($0.outpoint.txid), vout: $0.outpoint.vout),
            locked: $0.locked)
    }
    do {
        try handler.persistWalletChangesetOutpointLocks(
            walletId: Data(bytes: walletId, count: 32), locks: changes)
        return 0
    } catch { return -1 }
}

/// C shim for `on_load_wallet_locked_outpoints_fn`. Hands Rust one array of
/// flat rows, released by the free shim below; no lock crosses as a null
/// array with a zero count. A stored key that is not 36 bytes names no
/// outpoint: the load fails, as for an unreadable store, rather than
/// handing back the rest without it.
private func loadWalletLockedOutpointsCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    outOutpoints: UnsafeMutablePointer<UnsafePointer<OutPointFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context, let walletId, let outOutpoints, let outCount else { return -1 }
    outOutpoints.pointee = nil
    outCount.pointee = 0
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let keys: [Data]
    do {
        keys = try handler.loadWalletLockedOutpoints(walletId: Data(bytes: walletId, count: 32))
    } catch { return -1 }
    guard keys.allSatisfy({ $0.count == 36 }) else { return -1 }
    guard !keys.isEmpty else { return 0 }
    let buffer = UnsafeMutablePointer<OutPointFFI>.allocate(capacity: keys.count)
    for (index, key) in keys.enumerated() {
        var entry = OutPointFFI()
        Swift.withUnsafeMutableBytes(of: &entry.txid) { _ = key.prefix(32).copyBytes(to: $0) }
        var vout: UInt32 = 0
        Swift.withUnsafeMutableBytes(of: &vout) { _ = key.suffix(4).copyBytes(to: $0) }
        entry.vout = UInt32(littleEndian: vout)
        (buffer + index).initialize(to: entry)
    }
    outOutpoints.pointee = UnsafePointer(buffer)
    outCount.pointee = UInt(keys.count)
    return 0
}

/// C shim for `on_load_wallet_locked_outpoints_free_fn`: the rows are flat,
/// so releasing the array is all there is to it.
private func loadWalletLockedOutpointsFreeCallback(
    context: UnsafeMutableRawPointer?, outpoints: UnsafePointer<OutPointFFI>?, count: UInt
) {
    guard let outpoints else { return }
    let buffer = UnsafeMutablePointer(mutating: outpoints)
    buffer.deinitialize(count: Int(count))
    buffer.deallocate()
}

/// C shim for `on_persist_wallet_changeset_pending_broadcasts_fn`. Copies
/// every entry and its bytes before calling the handler, so Rust can drop them
/// on return. An entry with no bytes deletes its row. A non-zero return fails
/// the round, and Rust then does not send the transaction; which one says
/// whether trying again can help (`PendingBroadcastPersistenceError.rc`).
private func persistWalletChangesetPendingBroadcastsCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    rows: UnsafePointer<PendingBroadcastFFI>?, rowsCount: UInt
) -> Int32 {
    guard let context, let walletId, rowsCount == 0 || rows != nil else {
        return PlatformWalletPersistRC.constraint
    }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let changes = UnsafeBufferPointer(start: rows, count: Int(rowsCount)).map {
        row -> PlatformWalletPersistenceHandler.PendingBroadcastChange in
        let txid = hashData(row.txid)
        guard let bytes = row.tx_bytes else { return .delete(txid: txid) }
        return .store(.init(
            txid: txid, transactionData: Data(bytes: bytes, count: Int(row.tx_bytes_len)),
            storedAtMs: row.stored_at_ms))
    }
    do {
        try handler.persistWalletChangesetPendingBroadcasts(
            walletId: Data(bytes: walletId, count: 32), changes: changes)
        return 0
    } catch { return PendingBroadcastPersistenceError.rc(for: error) }
}

/// C shim for `on_load_wallet_pending_broadcasts_fn`. Hands Rust one array
/// whose entries point to bytes of their own, all released by the free shim
/// below; no row crosses as a null array with a zero count. Whether the bytes
/// are a transaction is for Rust to see. A failure is answered as in
/// `persistWalletChangesetPendingBroadcastsCallback`.
private func loadWalletPendingBroadcastsCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    outRows: UnsafeMutablePointer<UnsafePointer<PendingBroadcastFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context, let walletId, let outRows, let outCount else {
        return PlatformWalletPersistRC.constraint
    }
    outRows.pointee = nil
    outCount.pointee = 0
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let pending: [PlatformWalletPersistenceHandler.PendingBroadcast]
    do {
        pending = try handler.loadWalletPendingBroadcasts(walletId: Data(bytes: walletId, count: 32))
    } catch { return PendingBroadcastPersistenceError.rc(for: error) }
    guard !pending.isEmpty else { return 0 }
    let buffer = UnsafeMutablePointer<PendingBroadcastFFI>.allocate(capacity: pending.count)
    for (index, row) in pending.enumerated() {
        var entry = PendingBroadcastFFI()
        Swift.withUnsafeMutableBytes(of: &entry.txid) { _ = row.txid.copyBytes(to: $0) }
        entry.stored_at_ms = row.storedAtMs
        let bytes = UnsafeMutablePointer<UInt8>.allocate(capacity: row.transactionData.count)
        row.transactionData.copyBytes(to: bytes, count: row.transactionData.count)
        entry.tx_bytes = UnsafePointer(bytes)
        entry.tx_bytes_len = UInt(row.transactionData.count)
        (buffer + index).initialize(to: entry)
    }
    outRows.pointee = UnsafePointer(buffer)
    outCount.pointee = UInt(pending.count)
    return 0
}

/// C shim for `on_load_wallet_pending_broadcasts_free_fn`.
private func loadWalletPendingBroadcastsFreeCallback(
    context: UnsafeMutableRawPointer?, rows: UnsafePointer<PendingBroadcastFFI>?, count: UInt
) {
    guard let rows else { return }
    let buffer = UnsafeMutablePointer(mutating: rows)
    for row in UnsafeBufferPointer(start: rows, count: Int(count)) {
        row.tx_bytes?.deallocate()
    }
    buffer.deinitialize(count: Int(count))
    buffer.deallocate()
}

/// C shim for `on_persist_wallet_changeset_account_balances_fn`. Copies
/// every row before calling the handler, so Rust can drop its array on
/// return. A row the store does not hold is skipped by the handler, not
/// reported; a read that fails, or a call Rust could not have made (a
/// missing context or wallet id, or rows with no array), fails the round.
private func persistWalletChangesetAccountBalancesCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    balances: UnsafePointer<AccountBalanceChangeFFI>?, balancesCount: UInt
) -> Int32 {
    guard let context, let walletId else { return -1 }
    guard balancesCount == 0 || balances != nil else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let changes = UnsafeBufferPointer(start: balances, count: Int(balancesCount)).map { row in
        PlatformWalletPersistenceHandler.AccountBalanceChange(
            account: PlatformWalletPersistenceHandler.AccountLookupKey(
                typeTag: UInt32(row.type_tag),
                index: row.index,
                standardTag: UInt8(row.standard_tag),
                registrationIndex: row.registration_index,
                keyClass: row.key_class,
                userIdentityId: withUnsafeBytes(of: row.user_identity_id) { Data($0) },
                friendIdentityId: withUnsafeBytes(of: row.friend_identity_id) { Data($0) }
            ),
            confirmed: row.confirmed,
            unconfirmed: row.unconfirmed
        )
    }
    do {
        try handler.persistWalletChangesetAccountBalances(
            walletId: Data(bytes: walletId, count: 32), balances: changes)
        return 0
    } catch { return -1 }
}

private extension PlatformWalletPersistenceHandler.P2pqkhAddressSlot {
    init(_ row: PersistentPlatformP2pqkhAddress) {
        self.init(
            accountIndex: row.accountIndex, keyClass: row.keyClass,
            keyType: row.keyType, addressIndex: row.addressIndex)
    }
}

/// C shim for `on_persist_p2pqkh_addresses_fn`. Copies every entry before
/// calling the handler, so Rust can drop its array on return. A non-zero
/// return fails the round.
private func persistP2pqkhAddressesCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    entries: UnsafePointer<P2pqkhAddressEntryFFI>?, entriesCount: UInt
) -> Int32 {
    guard let context, let walletId else { return -1 }
    guard entriesCount == 0 || entries != nil else { return -1 }
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let addresses = UnsafeBufferPointer(start: entries, count: Int(entriesCount)).map {
        PlatformWalletPersistenceHandler.P2pqkhAddressEntry(
            slot: .init(
                accountIndex: $0.account_index, keyClass: $0.key_class,
                keyType: $0.key_type, addressIndex: $0.address_index),
            hash: hashData($0.hash),
            funds: $0.has_funds
                ? .init(balance: $0.balance, nonce: $0.nonce, asOfHeight: $0.as_of_height) : nil,
            used: $0.used)
    }
    do {
        try handler.persistP2pqkhAddresses(walletId: Data(bytes: walletId, count: 32), entries: addresses)
        return 0
    } catch { return -1 }
}

/// C shim for `on_load_wallet_p2pqkh_addresses_fn`. Hands Rust one array of
/// flat rows, released by the free shim below; no address crosses as a null
/// array with a zero count. A stored hash that is not 32 bytes fails the
/// load, as an unreadable store does.
private func loadWalletP2pqkhAddressesCallback(
    context: UnsafeMutableRawPointer?, walletId: UnsafePointer<UInt8>?,
    outEntries: UnsafeMutablePointer<UnsafePointer<P2pqkhAddressEntryFFI>?>?,
    outCount: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard let context, let walletId, let outEntries, let outCount else { return -1 }
    outEntries.pointee = nil
    outCount.pointee = 0
    let handler = Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(context).takeUnretainedValue()
    let addresses: [PlatformWalletPersistenceHandler.P2pqkhAddressEntry]
    do {
        addresses = try handler.loadWalletP2pqkhAddresses(walletId: Data(bytes: walletId, count: 32))
    } catch { return -1 }
    guard addresses.allSatisfy({ $0.hash.count == 32 }) else { return -1 }
    guard !addresses.isEmpty else { return 0 }
    let buffer = UnsafeMutablePointer<P2pqkhAddressEntryFFI>.allocate(capacity: addresses.count)
    for (index, address) in addresses.enumerated() {
        var entry = P2pqkhAddressEntryFFI()
        entry.account_index = address.slot.accountIndex
        entry.key_class = address.slot.keyClass
        entry.key_type = address.slot.keyType
        entry.address_index = address.slot.addressIndex
        entry.used = address.used
        if let funds = address.funds {
            entry.has_funds = true
            entry.balance = funds.balance
            entry.nonce = funds.nonce
            entry.as_of_height = funds.asOfHeight
        }
        Swift.withUnsafeMutableBytes(of: &entry.hash) { _ = address.hash.copyBytes(to: $0) }
        (buffer + index).initialize(to: entry)
    }
    outEntries.pointee = UnsafePointer(buffer)
    outCount.pointee = UInt(addresses.count)
    return 0
}

/// C shim for `on_load_wallet_p2pqkh_addresses_free_fn`: the rows are flat,
/// so releasing the array is all there is to it.
private func loadWalletP2pqkhAddressesFreeCallback(
    context: UnsafeMutableRawPointer?, entries: UnsafePointer<P2pqkhAddressEntryFFI>?, count: UInt
) {
    guard let entries else { return }
    let buffer = UnsafeMutablePointer(mutating: entries)
    buffer.deinitialize(count: Int(count))
    buffer.deallocate()
}
