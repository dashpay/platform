import DashShieldedFFI
import Foundation

/// A promise's resolve block, as the React Native module passes it.
public typealias DashShieldedResolve = @Sendable (Any?) -> Void
/// A promise's reject block, as the React Native module passes it.
public typealias DashShieldedReject = @Sendable (String, String, NSError?) -> Void

/// The Swift half of the React Native module `DashShielded`, for its
/// Objective-C++ class only (`ios/DashShielded.mm`): the codegen spec of
/// `src/NativeDashShielded.ts` over the C functions of `libdashshielded`
/// (`dash_shielded.h`), whose answers `jsValue(of:)` reads.
///
/// It marshals only. Each method runs one library call on a background
/// thread, because every library call blocks until it returns.
@objc(DashShieldedImpl)
public final class DashShieldedImpl: NSObject, Sendable {
    /// This instance as the library knows it. No other instance reaches the wallets it opens, which
    /// the library keeps open for the process, longer than React Native keeps the instance.
    private let host = dash_shielded_host_new()

    /// React Native drops this instance, as on a reload: has the library close the wallets the
    /// instance opened, so the next instance can open them. Returns at once. A payment is finished
    /// before its wallet closes.
    @objc public func invalidate() {
        dash_shielded_host_abandon(host)
    }

    // MARK: - Opening and syncing a wallet

    @objc(initialize:account:alias:network:defaultHost:defaultPort:resolve:reject:)
    public func initialize(
        _ mnemonicSeed: Any?, account: Double, alias: Any?, network: Any?, defaultHost: Any?, defaultPort: Double,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (mnemonicSeed: try Self.string(mnemonicSeed, "mnemonicSeed"),
             account: try Self.index(account, "account"),
             alias: try Self.string(alias, "alias"),
             network: try Self.string(network, "network"),
             defaultHost: try Self.string(defaultHost, "defaultHost"),
             defaultPort: try Self.index(defaultPort, "defaultPort"))
        }
        Self.run(arguments, resolve, reject) { [host] in
            dash_shielded_initialize(
                host, $0.mnemonicSeed, $0.account, $0.alias, $0.network, $0.defaultHost, $0.defaultPort
            )
        }
    }

    @objc(stop:resolve:reject:)
    public func stop(_ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) { [host] in
            dash_shielded_stop(host, $0)
        }
    }

    @objc(startSync:resolve:reject:)
    public func startSync(_ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) { [host] in
            dash_shielded_start_sync(host, $0)
        }
    }

    @objc(stopSync:resolve:reject:)
    public func stopSync(_ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) { [host] in
            dash_shielded_stop_sync(host, $0)
        }
    }

    @objc(poll:resolve:reject:)
    public func poll(_ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) { [host] in
            dash_shielded_poll(host, $0)
        }
    }

    // MARK: - Addresses of an open wallet

    @objc(deriveShieldedAddress:resolve:reject:)
    public func deriveShieldedAddress(
        _ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) { [host] in
            dash_shielded_derive_shielded_address(host, $0)
        }
    }

    @objc(platformReceiveAddress:account:resolve:reject:)
    public func platformReceiveAddress(
        _ alias: Any?, account: Double, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (alias: try Self.string(alias, "alias"), account: try Self.index(account, "account"))
        }
        Self.run(arguments, resolve, reject) { [host] in
            dash_shielded_platform_receive_address(host, $0.alias, $0.account)
        }
    }

    // MARK: - Spending

    @objc(proposeTransfer:amountCredits:toAddress:memo:resolve:reject:)
    public func proposeTransfer(
        _ alias: Any?, amountCredits: Any?, toAddress: Any?, memo: Any?,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (alias: try Self.string(alias, "alias"),
             amountCredits: try Self.string(amountCredits, "amountCredits"),
             toAddress: try Self.string(toAddress, "toAddress"),
             memo: try Self.optionalString(memo, "memo"))
        }
        Self.run(arguments, resolve, reject) { [host] in
            dash_shielded_propose_transfer(host, $0.alias, $0.amountCredits, $0.toAddress, $0.memo)
        }
    }

    @objc(createTransfer:proposalId:mnemonicSeed:resolve:reject:)
    public func createTransfer(
        _ alias: Any?, proposalId: Any?, mnemonicSeed: Any?,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (alias: try Self.string(alias, "alias"),
             proposalId: try Self.string(proposalId, "proposalId"),
             mnemonicSeed: try Self.string(mnemonicSeed, "mnemonicSeed"))
        }
        // Unplaced, a transfer is not known to be unsent: an earlier call with this proposal may
        // have sent it, before the app was last started.
        Self.run(arguments, resolve, reject, unplaced: "MAYBE_SENT", unclassed: "MAYBE_SENT") { [host] in
            dash_shielded_create_transfer(host, $0.alias, $0.proposalId, $0.mnemonicSeed)
        }
    }

    @objc(transferHold:resolve:reject:)
    public func transferHold(
        _ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) { [host] in
            dash_shielded_transfer_hold(host, $0)
        }
    }

    @objc(releaseTransferHold:account:txid:acknowledgePossibleExecution:resolve:reject:)
    public func releaseTransferHold(
        _ alias: Any?, account: Double, txid: Any?, acknowledgePossibleExecution: Bool,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (alias: try Self.string(alias, "alias"),
             account: try Self.index(account, "account"),
             txid: try Self.string(txid, "txid"))
        }
        Self.run(arguments, resolve, reject) { [host] in
            dash_shielded_release_transfer_hold(host, $0.alias, $0.account, $0.txid, acknowledgePossibleExecution)
        }
    }

    @objc(releaseUnreadableTransferHold:acknowledgePossibleExecution:resolve:reject:)
    public func releaseUnreadableTransferHold(
        _ alias: Any?, acknowledgePossibleExecution: Bool,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) { [host] in
            dash_shielded_release_unreadable_transfer_hold(host, $0, acknowledgePossibleExecution)
        }
    }

    @objc(unshield:toAddress:amountCredits:mnemonicSeed:resolve:reject:)
    public func unshield(
        _ alias: Any?, toAddress: Any?, amountCredits: Any?, mnemonicSeed: Any?,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (alias: try Self.string(alias, "alias"),
             toAddress: try Self.string(toAddress, "toAddress"),
             amountCredits: try Self.string(amountCredits, "amountCredits"),
             mnemonicSeed: try Self.string(mnemonicSeed, "mnemonicSeed"))
        }
        Self.run(arguments, resolve, reject, unplaced: "NOT_SENT", unclassed: "MAYBE_SENT") { [host] in
            dash_shielded_unshield(host, $0.alias, $0.toAddress, $0.amountCredits, $0.mnemonicSeed)
        }
    }

    @objc(shieldedWithdraw:toCoreAddress:amountCredits:coreFeePerByte:mnemonicSeed:resolve:reject:)
    public func shieldedWithdraw(
        _ alias: Any?, toCoreAddress: Any?, amountCredits: Any?, coreFeePerByte: Double, mnemonicSeed: Any?,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (alias: try Self.string(alias, "alias"),
             toCoreAddress: try Self.string(toCoreAddress, "toCoreAddress"),
             amountCredits: try Self.string(amountCredits, "amountCredits"),
             coreFeePerByte: try Self.index(coreFeePerByte, "coreFeePerByte"),
             mnemonicSeed: try Self.string(mnemonicSeed, "mnemonicSeed"))
        }
        Self.run(arguments, resolve, reject, unplaced: "NOT_SENT", unclassed: "MAYBE_SENT") { [host] in
            dash_shielded_withdraw(
                host, $0.alias, $0.toCoreAddress, $0.amountCredits, $0.coreFeePerByte, $0.mnemonicSeed
            )
        }
    }

    // MARK: - Calls that need no open wallet

    @objc(isValidAddress:network:resolve:reject:)
    public func isValidAddress(
        _ address: Any?, network: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (address: try Self.string(address, "address"), network: try Self.string(network, "network"))
        }
        Self.run(arguments, resolve, reject) {
            dash_shielded_is_valid_address($0.address, $0.network)
        }
    }

    @objc(deriveViewingKey:network:resolve:reject:)
    public func deriveViewingKey(
        _ mnemonicSeed: Any?, network: Any?,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (mnemonicSeed: try Self.string(mnemonicSeed, "mnemonicSeed"), network: try Self.string(network, "network"))
        }
        Self.run(arguments, resolve, reject) {
            dash_shielded_derive_viewing_key($0.mnemonicSeed, $0.network)
        }
    }

    @objc(deriveShieldedAddressFromSeed:network:account:resolve:reject:)
    public func deriveShieldedAddressFromSeed(
        _ mnemonicSeed: Any?, network: Any?, account: Double,
        resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (mnemonicSeed: try Self.string(mnemonicSeed, "mnemonicSeed"),
             network: try Self.string(network, "network"),
             account: try Self.index(account, "account"))
        }
        Self.run(arguments, resolve, reject) {
            dash_shielded_derive_shielded_address_from_seed($0.mnemonicSeed, $0.network, $0.account)
        }
    }

    @objc(warmUpProver:reject:)
    public func warmUpProver(_ resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(.success(()), resolve, reject) {
            dash_shielded_warm_up_prover()
        }
    }

    @objc(isProverReady:reject:)
    public func isProverReady(_ resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(.success(()), resolve, reject) {
            dash_shielded_is_prover_ready()
        }
    }

    // MARK: - Running a call

    /// Runs `call` with the arguments on a background thread of its own and
    /// settles the promise with its result (`nil` resolves `undefined`). A
    /// failure rejects with the code of `src/errors.ts` that matches the
    /// library's own class of it. Arguments that did not convert reject
    /// without any library call.
    ///
    /// A failure the library did not class is classed by when it struck: before the library call
    /// with the code `unplaced`, from there on with `unclassed`. For a call that spends the second
    /// is `MAYBE_SENT`: the payment may be out, also when only its result was not handed back.
    ///
    /// A thread of its own, not a dispatch queue: a library call blocks until
    /// it returns, a sync or a proof for seconds, and a blocked thread of the
    /// dispatch pool is one the rest of the app cannot use. The library does
    /// its work on threads of its own, so this one only waits.
    private static func run<Arguments: Sendable>(
        _ arguments: Result<Arguments, Error>,
        _ resolve: @escaping DashShieldedResolve,
        _ reject: @escaping DashShieldedReject,
        unplaced: String = "SHIELDED_ERROR",
        unclassed: String = "SHIELDED_ERROR",
        _ call: @escaping @Sendable (Arguments) -> DashShieldedAnswer
    ) {
        let thread = Thread {
            autoreleasepool {
                var code = unplaced
                do {
                    let arguments = try arguments.get()
                    try documentDirectory.ensure()
                    code = unclassed
                    resolve(try jsValue(of: call(arguments)))
                } catch let failure as LibraryFailure {
                    reject(failure.code, failure.reason, nil)
                } catch {
                    reject(code, error.localizedDescription, nil)
                }
            }
        }
        thread.name = "org.dashfoundation.shielded"
        thread.qualityOfService = .userInitiated
        thread.start()
    }

    /// One for the process, like the library's own setting.
    private static let documentDirectory = DocumentDirectory()

    // MARK: - Arguments

    /// A refused argument. The message names the argument and never a string's
    /// value, which may be the mnemonic.
    private struct ArgumentError: LocalizedError {
        let errorDescription: String?
    }

    private static func string(_ value: Any?, _ name: String) throws -> String {
        guard let string = value as? String else {
            throw ArgumentError(errorDescription: "\(name) must be a string")
        }
        // A C string ends at its first NUL, so the library would read other text than it was given.
        guard !string.utf8.contains(0) else {
            throw ArgumentError(errorDescription: "\(name) must not contain a NUL character")
        }
        return string
    }

    /// `nil` and `NSNull` are both JavaScript's `null`: not given.
    private static func optionalString(_ value: Any?, _ name: String) throws -> String? {
        guard let value, !(value is NSNull) else { return nil }
        return try string(value, name)
    }

    /// A JavaScript number as the unsigned 32-bit integer the library takes. A
    /// JavaScript number is a double, and `UInt32(_:)` would drop a fraction
    /// without saying so, and crash on a negative or oversized value.
    private static func index(_ value: Double, _ name: String) throws -> UInt32 {
        guard let index = UInt32(exactly: value) else {
            throw ArgumentError(
                errorDescription: "\(name) must be a whole number from 0 to \(UInt32.max), got \(value)"
            )
        }
        return index
    }
}

/// Tells the library, once, where wallet files go.
private final class DocumentDirectory: @unchecked Sendable {
    /// Guards `isSet`.
    private let lock = NSLock()
    private var isSet = false

    /// Wallet files go under the app's Application Support folder, which only
    /// the app can read. A failure is thrown and tried again by the next call.
    func ensure() throws {
        lock.lock()
        defer { lock.unlock() }
        if isSet { return }
        let files = FileManager.default
        var directory = try files
            .url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
            .appendingPathComponent("dash-shielded", isDirectory: true)
        try files.createDirectory(at: directory, withIntermediateDirectories: true)
        // The mnemonic restores the wallet, so its files stay out of the
        // device's backups.
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try directory.setResourceValues(values)
        _ = try jsValue(of: dash_shielded_set_document_directory(directory.path))
        isSet = true
    }
}
