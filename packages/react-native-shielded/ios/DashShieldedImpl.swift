import Foundation

/// A promise's resolve block, as the React Native module passes it.
public typealias DashShieldedResolve = @Sendable (Any?) -> Void
/// A promise's reject block, as the React Native module passes it.
public typealias DashShieldedReject = @Sendable (String, String, NSError?) -> Void

/// The Swift half of the React Native module `DashShielded`, for its
/// Objective-C++ class only (`ios/DashShielded.mm`): the codegen spec of
/// `src/NativeDashShielded.ts` over `libdashshielded`, through the Swift
/// UniFFI generates from the crate's interface (`ios/vendor/dash.swift`).
///
/// It marshals only. Each method runs one library call on a background
/// thread, because every library call blocks until it returns.
///
/// The library's functions are free functions of this same Swift module, and
/// most share their name with a method here. They are called with the module's
/// name in front (`DashShieldedReactNative.poll`, the podspec's
/// `module_name`), which always means the library's function.
@objc(DashShieldedImpl)
public final class DashShieldedImpl: NSObject, Sendable {
    private let wallets = OpenWallets()

    /// React Native drops this instance, as on a reload: gives up the wallets it opened. The library
    /// finishes a payment before it closes its wallet.
    @objc public func invalidate() {
        wallets.abandonAll()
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
        Self.run(arguments, resolve, reject) { [wallets] in
            let arguments = $0
            try wallets.opening(arguments.alias) {
                try DashShieldedReactNative.initialize(
                    mnemonicSeed: arguments.mnemonicSeed,
                    account: arguments.account,
                    alias: arguments.alias,
                    networkName: arguments.network,
                    defaultHost: arguments.defaultHost,
                    defaultPort: arguments.defaultPort
                )
            }
            return nil
        }
    }

    @objc(stop:resolve:reject:)
    public func stop(_ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) { [wallets] in
            let stopped = try DashShieldedReactNative.stop(alias: $0)
            wallets.closed($0)
            return stopped
        }
    }

    @objc(startSync:resolve:reject:)
    public func startSync(_ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) {
            try DashShieldedReactNative.startSync(alias: $0)
            return nil
        }
    }

    @objc(stopSync:resolve:reject:)
    public func stopSync(_ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) {
            try DashShieldedReactNative.stopSync(alias: $0)
            return nil
        }
    }

    @objc(poll:resolve:reject:)
    public func poll(_ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) {
            Self.dictionary(try DashShieldedReactNative.poll(alias: $0))
        }
    }

    // MARK: - Addresses of an open wallet

    @objc(deriveShieldedAddress:resolve:reject:)
    public func deriveShieldedAddress(
        _ alias: Any?, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        Self.run(Result { try Self.string(alias, "alias") }, resolve, reject) {
            let addresses = try DashShieldedReactNative.deriveShieldedAddress(alias: $0)
            return ["shieldedAddress": addresses.shieldedAddress]
        }
    }

    @objc(platformReceiveAddress:account:resolve:reject:)
    public func platformReceiveAddress(
        _ alias: Any?, account: Double, resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject
    ) {
        let arguments = Result {
            (alias: try Self.string(alias, "alias"), account: try Self.index(account, "account"))
        }
        Self.run(arguments, resolve, reject) {
            try DashShieldedReactNative.platformReceiveAddress(alias: $0.alias, account: $0.account)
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
        Self.run(arguments, resolve, reject) {
            let proposal = try DashShieldedReactNative.proposeTransfer(
                alias: $0.alias, amountCredits: $0.amountCredits, toAddress: $0.toAddress, memo: $0.memo
            )
            return ["proposalId": proposal.proposalId, "feeCredits": proposal.feeCredits]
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
        Self.run(arguments, resolve, reject, unplaced: "MAYBE_SENT", unclassed: "MAYBE_SENT") {
            let spend = try DashShieldedReactNative.createTransfer(
                alias: $0.alias, proposalId: $0.proposalId, mnemonicSeed: $0.mnemonicSeed
            )
            return [
                "txid": spend.txid,
                "amountCredits": spend.amountCredits,
                "feeCredits": spend.feeCredits,
                "toAddress": spend.toAddress,
            ]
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
        Self.run(arguments, resolve, reject, unplaced: "NOT_SENT", unclassed: "MAYBE_SENT") {
            try DashShieldedReactNative.unshield(
                alias: $0.alias,
                toAddress: $0.toAddress,
                amountCredits: $0.amountCredits,
                mnemonicSeed: $0.mnemonicSeed
            )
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
        Self.run(arguments, resolve, reject, unplaced: "NOT_SENT", unclassed: "MAYBE_SENT") {
            try DashShieldedReactNative.shieldedWithdraw(
                alias: $0.alias,
                toCoreAddress: $0.toCoreAddress,
                amountCredits: $0.amountCredits,
                coreFeePerByte: $0.coreFeePerByte,
                mnemonicSeed: $0.mnemonicSeed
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
            DashShieldedReactNative.isValidAddress(address: $0.address, network: $0.network)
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
            try DashShieldedReactNative.deriveViewingKey(mnemonicSeed: $0.mnemonicSeed, network: $0.network)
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
            try DashShieldedReactNative.deriveShieldedAddressFromSeed(
                mnemonicSeed: $0.mnemonicSeed, network: $0.network, account: $0.account
            )
        }
    }

    @objc(warmUpProver:reject:)
    public func warmUpProver(_ resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(.success(()), resolve, reject) {
            try DashShieldedReactNative.warmUpProver()
            return nil
        }
    }

    @objc(isProverReady:reject:)
    public func isProverReady(_ resolve: @escaping DashShieldedResolve, reject: @escaping DashShieldedReject) {
        Self.run(.success(()), resolve, reject) {
            DashShieldedReactNative.isProverReady()
        }
    }

    // MARK: - Running a call

    /// Runs `body` with the arguments on a background thread of its own and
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
        _ body: @escaping @Sendable (Arguments) throws -> Any?
    ) {
        let thread = Thread {
            autoreleasepool {
                var code = unplaced
                do {
                    let arguments = try arguments.get()
                    try documentDirectory.ensure()
                    code = unclassed
                    resolve(try body(arguments))
                } catch DashError.NotSent(let reason, let retryable) {
                    reject(retryable ? "NOT_SENT_RETRYABLE" : "NOT_SENT", reason, nil)
                } catch DashError.MaybeSent(let reason) {
                    reject("MAYBE_SENT", reason, nil)
                } catch DashError.Internal(let reason) {
                    reject(code, reason, nil)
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

    // MARK: - Results

    /// The shape of `NativePoll`.
    private static func dictionary(_ poll: Poll) -> [String: Any] {
        [
            "alias": poll.alias,
            "status": poll.status,
            "scanProgress": poll.scanProgress,
            "networkBlockHeight": poll.networkBlockHeight,
            "availableCredits": poll.availableCredits,
            "totalCredits": poll.totalCredits,
            "transactions": poll.transactions.map(dictionary),
        ]
    }

    /// The shape of `NativeTransaction`: an absent value is `null`.
    private static func dictionary(_ transaction: Transaction) -> [String: Any] {
        [
            "txid": transaction.txid,
            "blockTimeInSeconds": transaction.blockTimeInSeconds ?? NSNull(),
            "minedHeight": transaction.minedHeight ?? NSNull(),
            "direction": transaction.direction,
            "value": transaction.value,
            "fee": transaction.fee ?? NSNull(),
            "toAddress": transaction.toAddress ?? NSNull(),
            "memos": transaction.memos,
            "status": transaction.status,
        ]
    }
}

/// The wallets one module instance has open. They outlive the instance: the library keeps them for
/// the process. So when React Native drops the instance it gives them up, and the next one can open
/// them.
private final class OpenWallets: @unchecked Sendable {
    /// Guards the rest.
    private let lock = NSLock()
    private var aliases: Set<String> = []
    private var gone = false

    /// Runs `open`, the call that opens `alias`.
    func opening(_ alias: String, _ open: () throws -> Void) throws {
        // A second open of the same alias fails, and must not take the first one off the list.
        let added = lock.withLock { aliases.insert(alias).inserted }
        do {
            try open()
        } catch {
            if added { closed(alias) }
            throw error
        }
        // The instance went away before the library knew of the wallet.
        if lock.withLock({ gone }) { abandon(alias: alias) }
    }

    func closed(_ alias: String) {
        lock.withLock { _ = aliases.remove(alias) }
    }

    /// The instance goes away.
    func abandonAll() {
        let left = lock.withLock {
            gone = true
            defer { aliases.removeAll() }
            return aliases
        }
        left.forEach { abandon(alias: $0) }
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
        try setDocumentDirectory(path: directory.path)
        isSet = true
    }
}
