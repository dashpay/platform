import DashSDKFFI
import Foundation

/// How a search for a wallet's post-quantum (P2PQKH) Platform addresses ended
/// (`PlatformWalletManager.discoverP2pqkhAddresses(walletId:keyType:storage:stop:)`).
/// Only `complete` says that every address was found and looked at. Whether the
/// balance may be short is `P2pqkhDiscovery.showsEveryCredit`, not a list of
/// ends.
public enum P2pqkhDiscoveryEnd: Sendable, Equatable, CaseIterable {
    /// No end was reported, or one this SDK does not know.
    case notEnded
    /// The wallet holds every address up to the gap limit past the highest
    /// used one in each account, and a balance pass of this session looked at
    /// every one.
    case complete
    /// The network does not have the address type yet. The addresses the
    /// wallet lacked were derived and stored, and no pass looked at them.
    case networkWithoutAddressType
    /// Several passes in a row found no further address used and still left
    /// the state of an address unknown. A further address may be used.
    case unresolved
    /// The search ran as many passes as one search may and was not done. The
    /// same call continues from where this one ended.
    case passLimit
    /// The search was stopped (`P2pqkhDiscoveryStop.stop()`, a cancelled task,
    /// or the manager's `shutdown()`, `lockWallet(walletId:)` or
    /// `resetPlatformAddressSyncState()`).
    case stopped
    /// The Platform address sync state was reset while the search ran, or the
    /// manager takes no balance pass because a reset or a shutdown is under
    /// way.
    case syncClosed

    init(ffi: P2pqkhDiscoveryEndFFI) {
        switch ffi {
        case P2PQKH_DISCOVERY_END_FFI_COMPLETE: self = .complete
        case P2PQKH_DISCOVERY_END_FFI_NETWORK_WITHOUT_ADDRESS_TYPE: self = .networkWithoutAddressType
        case P2PQKH_DISCOVERY_END_FFI_UNRESOLVED: self = .unresolved
        case P2PQKH_DISCOVERY_END_FFI_PASS_LIMIT: self = .passLimit
        case P2PQKH_DISCOVERY_END_FFI_STOPPED: self = .stopped
        case P2PQKH_DISCOVERY_END_FFI_SYNC_CLOSED: self = .syncClosed
        default: self = .notEnded
        }
    }
}

/// What a search for a wallet's post-quantum (P2PQKH) Platform addresses did
/// and how it ended. Whatever the end, the wallet keeps, and has stored, what
/// the search derived and found.
public struct P2pqkhDiscovery: Sendable, Equatable {
    /// How the search ended.
    public let end: P2pqkhDiscoveryEnd
    /// How many addresses the search derived and stored.
    public let derived: UInt64
    /// How many balance passes the search ran.
    public let passes: UInt32

    /// Whether the credits the wallet shows for its P2PQKH addresses are all
    /// it owns there, as far as the search can say. Rust's answer: true after
    /// a complete search, and on a network that does not have the address type
    /// yet, where no credit can be at such an address. When false, and when
    /// the search threw, tell the user that the balance may be short.
    public let showsEveryCredit: Bool

    /// Whether the wallet holds every address it should and a pass has looked
    /// at each. When false, search again later.
    public var isComplete: Bool { end == .complete }

    public init(
        end: P2pqkhDiscoveryEnd, derived: UInt64, passes: UInt32, showsEveryCredit: Bool
    ) {
        self.end = end
        self.showsEveryCredit = showsEveryCredit
        self.derived = derived
        self.passes = passes
    }

    init(ffi: P2pqkhDiscoveryFFI) {
        let end = P2pqkhDiscoveryEnd(ffi: ffi.end)
        self.init(
            end: end, derived: ffi.derived, passes: ffi.passes,
            // An end this SDK cannot read vouches for no balance.
            showsEveryCredit: ffi.shows_every_credit && end != .notEnded)
    }
}

/// Ends one search for a wallet's post-quantum (P2PQKH) Platform addresses
/// early. Make it before the search starts and hand it over: a `stop()` at any
/// time after that is seen, also before the search took its first step.
///
/// Make a new one for each search: one handed over after `stop()` ends its
/// search at once.
public final class P2pqkhDiscoveryStop: Sendable {
    let handle: Handle

    public init() {
        handle = platform_wallet_p2pqkh_discovery_stop_create()
    }

    deinit {
        platform_wallet_p2pqkh_discovery_stop_destroy(handle)
    }

    /// End the search: it returns as `.stopped` before its next step. A
    /// balance pass under way is finished first, so that can take as long as
    /// one pass. Returns at once, on any thread, and may be called again.
    public func stop() {
        // Fails only for a handle that names no stop, and this one is freed
        // in `deinit`.
        platform_wallet_p2pqkh_discovery_stop(handle).discard()
    }
}

extension PlatformWalletManager {
    /// The native search. A type so that tests can stand in for it.
    typealias DiscoverP2pqkhCall = @Sendable (
        Handle, UnsafePointer<UInt8>?, UInt8, UnsafeMutablePointer<MnemonicResolverHandle>?, Handle,
        UnsafeMutablePointer<P2pqkhDiscoveryFFI>?
    ) -> PlatformWalletFFIResult

    /// A search parks its thread for as long as it runs, which can be
    /// minutes, so it gets a GCD thread and not one of Swift's cooperative
    /// pool.
    private nonisolated static let p2pqkhDiscoveryQueue = DispatchQueue(
        label: "org.dash.swift-dash-sdk.p2pqkh-discovery",
        qos: .userInitiated,
        attributes: .concurrent)

    /// Find every post-quantum (P2PQKH) Platform address of a wallet that
    /// holds or held credits: Rust derives the addresses of `keyType` the
    /// wallet lacks, runs a balance pass, and does both again until a pass
    /// finds no further address used.
    ///
    /// It covers every key type such an address may use, not only `keyType`,
    /// and `isComplete` and `showsEveryCredit` speak for all of them. Once per
    /// wallet Rust looks at the first addresses of the key types the wallet
    /// does not hold, which reads the mnemonic, and keeps a key type that was
    /// used.
    ///
    /// Call it once when a wallet is restored and each time it is unlocked,
    /// while the Keychain can be read. Do not loop over
    /// `ManagedPlatformAddressWallet.deriveP2pqkhAddresses(keyType:storage:)`
    /// and a sync instead: when to derive more is Rust's to decide.
    ///
    /// Only `P2pqkhDiscovery.isComplete` says that every address was found and
    /// looked at; `P2pqkhDiscovery.showsEveryCredit` says whether the balance
    /// may be short. After any other end, and after an error, the wallet keeps
    /// what was derived and found, and the same call continues from there.
    ///
    /// The mnemonic is read from `storage` at most once, when there first is
    /// an address to derive; Rust holds the seed until the search ends and
    /// wipes it then. A wallet that lacks no address, and whose addresses a
    /// pass of this session already looked at, costs neither a Keychain read
    /// nor a request.
    ///
    /// The search takes several network round trips. `stop` ends it early, as
    /// do cancelling the calling task and the manager's `shutdown()`,
    /// `lockWallet(walletId:)` for this wallet and
    /// `resetPlatformAddressSyncState()`, all through `stop`: the search
    /// returns `.stopped` (after a reset also `.syncClosed`) before its next
    /// step. The step under way is finished first, and when that ends or fails
    /// the search, the call returns that end or throws. It counts as
    /// an async operation of the manager until it returned, so meanwhile
    /// `deleteWallet(walletId:)` and
    /// `removeIdentityFromLiveWallets(identityId:)` are refused: stop it and
    /// wait for it first.
    ///
    /// Throws `.p2pqkhAddressStorageUnsupported` on a manager that does not
    /// store these addresses, and when no wallet is loaded under `walletId`,
    /// the mnemonic cannot be read or is another wallet's, the store refuses
    /// the addresses or what a pass found, or a balance pass fails.
    public func discoverP2pqkhAddresses(
        walletId: Data,
        keyType: UInt8 = ManagedPlatformAddressWallet.defaultP2pqkhKeyType,
        storage: WalletStorage = WalletStorage(),
        stop: P2pqkhDiscoveryStop? = nil
    ) async throws -> P2pqkhDiscovery {
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be 32 bytes, got \(walletId.count)")
        }
        try admitNativeOp("discoverP2pqkhAddresses")
        defer { finishNativeOp() }
        try ensureConfigured()

        // Made before the call starts, so that a cancellation is never lost.
        let stop = stop ?? P2pqkhDiscoveryStop()
        let running = UUID()
        runningP2pqkhDiscoveryStops[running] = (walletId, stop)
        defer { runningP2pqkhDiscoveryStops[running] = nil }
        if platformAddressResetsUnderWay > 0 { stop.stop() }

        let handle = self.handle
        let call = nativeDiscoverP2pqkhCall
        let resolver = MnemonicResolver(storage: storage)
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                Self.p2pqkhDiscoveryQueue.async {
                    continuation.resume(
                        with: Result {
                            // Rust calls back into `resolver`, which its handle
                            // does not retain.
                            try withExtendedLifetime((resolver, stop)) {
                                var discovery = P2pqkhDiscoveryFFI()
                                try walletId.withUnsafeBytes {
                                    call(
                                        handle, $0.bindMemory(to: UInt8.self).baseAddress, keyType,
                                        resolver.handle, stop.handle, &discovery)
                                }.check()
                                return P2pqkhDiscovery(ffi: discovery)
                            }
                        })
                }
            }
        } onCancel: {
            stop.stop()
        }
    }
}
