import Foundation
import SwiftData

/// A promise's resolve block, as the React Native module passes it.
public typealias DashSdkResolve = @Sendable (Any?) -> Void
/// A promise's reject block, as the React Native module passes it.
public typealias DashSdkReject = @Sendable (String, String, NSError) -> Void

/// The Swift half of the React Native module `DashSdk`, for its
/// Objective-C++ class only (`ios/DashSdk.mm`); hosts call the Swift SDK
/// directly.
///
/// Each method takes the values of one method of `src/NativeDashSdk.ts`,
/// converts every one of them to the Swift SDK's types (`DashSdkMarshal`)
/// before anything else, looks up the manager and wallet, makes the SDK call
/// on the main actor, where `PlatformWalletManager` lives, and resolves with
/// the result converted back, or rejects as `DashSdkErrors` describes. It
/// decides nothing: no validation the SDK does, no defaults, no retries, no
/// caching. A value from JavaScript that does not convert is refused with a
/// `bridge` error, so the same bad value always gives the same error.
@objc(DashSdkImpl)
public final class DashSdkImpl: NSObject, Sendable {
    /// The managers this module instance opened.
    private let registry: DashSdkRegistry

    /// `emit` delivers one `NativeEvent` to this instance's JavaScript.
    @objc public init(emit: @escaping @Sendable (NSDictionary) -> Void) {
        registry = DashSdkRegistry(emit: emit)
        super.init()
    }

    /// The module is going away: shut this instance's managers down.
    @objc public func invalidate() {
        let registry = self.registry
        Task { @MainActor in
            registry.invalidate()
        }
    }

    /// Rejects with a `bridge` error: an argument the Objective-C++ module
    /// found to be of another type than the spec gives it.
    @objc(rejectInvalidArgument:reject:)
    public static func rejectInvalidArgument(_ message: String, reject: @escaping DashSdkReject) {
        DashSdkErrors.reject(DashSdkBridgeError(message), with: reject)
    }

    /// Runs `body` on the main actor and settles the promise with its result
    /// (`nil` resolves `undefined`, `NSNull` resolves `null`) or its error.
    private func run(
        _ resolve: @escaping DashSdkResolve,
        _ reject: @escaping DashSdkReject,
        _ body: @escaping @Sendable @MainActor (DashSdkRegistry) async throws -> Any?
    ) {
        let registry = self.registry
        Task { @MainActor in
            do {
                resolve(try await body(registry))
            } catch {
                DashSdkErrors.reject(error, with: reject)
            }
        }
    }

    // MARK: - Setup

    @objc(openManagerWithNetwork:contextProvider:iosStorePath:resolve:reject:)
    public func openManager(
        network: String,
        contextProvider: String?,
        iosStorePath: String?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let chain = try DashSdkMarshal.network(network)
            let provider = try DashSdkMarshal.contextProvider(contextProvider)
            return try await registry.open(network: chain, contextProvider: provider, storePath: iosStorePath)
        }
    }

    @objc(closeManager:resolve:reject:)
    public func closeManager(
        _ managerId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            try await registry.close(managerId)
            return nil
        }
    }

    @objc(configureShielded:dbPath:resolve:reject:)
    public func configureShielded(
        _ managerId: String,
        dbPath: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            try registry.entry(managerId).manager.configureShielded(dbPath: dbPath)
            return nil
        }
    }

    @objc(loadWallets:resolve:reject:)
    public func loadWallets(
        _ managerId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let wallets = try await registry.entry(managerId).manager.loadFromPersistor()
            return DashSdkMarshal.hexList(wallets.map(\.walletId))
        }
    }

    @objc(createWallet:mnemonic:name:birthHeight:resolve:reject:)
    public func createWallet(
        _ managerId: String,
        mnemonic: String,
        name: String?,
        birthHeight: NSNumber?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        let birthHeight = birthHeight?.doubleValue
        run(resolve, reject) { registry in
            let height = try birthHeight.map { try DashSdkMarshal.uint32($0, field: "birthHeight") }
            let entry = try registry.entry(managerId)
            let wallet = try await entry.manager.createWallet(
                mnemonic: mnemonic, network: entry.network, name: name, birthHeight: height)
            do {
                try Self.storeWalletMnemonic(mnemonic, for: wallet.walletId)
            } catch {
                // A wallet that cannot sign is not left behind. The removal
                // is the SDK's synchronous `deleteWallet`, which refuses to
                // run beside another native operation in flight; when it
                // fails, the caller is told the wallet may remain.
                do {
                    try entry.manager.deleteWallet(walletId: wallet.walletId)
                } catch let removalError {
                    throw DashSdkWalletRemovalFailed(storageError: error, removalError: removalError)
                }
                throw error
            }
            return DashSdkMarshal.hex(wallet.walletId)
        }
    }

    /// Stores the mnemonic of a wallet `createWallet` just created in the
    /// Keychain under its wallet id. The Swift SDK's `createWallet` does not
    /// keep it, and every later call that derives from the seed (signing,
    /// the first shielded bind, contact request crypto) reads it back through
    /// `MnemonicResolver`. The SDK's `deleteWallet` removes it with the
    /// wallet.
    ///
    /// This follows the Swift SDK's current host contract. Whether the SDK
    /// should instead take the mnemonic from the host for each operation is
    /// an open question for the maintainers; this is the one place the module
    /// stores it.
    private static func storeWalletMnemonic(_ mnemonic: String, for walletId: Data) throws {
        try WalletStorage().storeMnemonic(mnemonic, for: walletId)
    }

    @objc(deleteWallet:walletId:resolve:reject:)
    public func deleteWallet(
        _ managerId: String,
        walletId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            try registry.entry(managerId).manager.deleteWallet(walletId: walletBytes)
            return nil
        }
    }

    @objc(walletIdentityIds:walletId:resolve:reject:)
    public func walletIdentityIds(
        _ managerId: String,
        walletId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let entry = try registry.entry(managerId)
            // Every manager the module opens has a model container, so it
            // always has a persistence handler.
            guard let persistence = entry.manager.persistence else {
                throw DashSdkBridgeError("manager \(managerId) has no persistence handler")
            }
            return DashSdkMarshal.hexList(try persistence.identityIdsForWallet(walletId: walletBytes))
        }
    }

    @objc(discoverIdentities:walletId:startIndex:gapLimit:resolve:reject:)
    public func discoverIdentities(
        _ managerId: String,
        walletId: String,
        startIndex: NSNumber?,
        gapLimit: NSNumber?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        let startIndex = startIndex?.doubleValue
        let gapLimit = gapLimit?.doubleValue
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let start = try startIndex.map { try DashSdkMarshal.uint32($0, field: "startIndex") }
            let gap = try gapLimit.map { try DashSdkMarshal.uint32($0, field: "gapLimit") }
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            return DashSdkMarshal.hexList(try await wallet.discoverIdentities(startIndex: start, gapLimit: gap))
        }
    }

    // MARK: - Names

    @objc(resolveName:walletId:name:resolve:reject:)
    public func resolveName(
        _ managerId: String,
        walletId: String,
        name: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            let identityId = try await wallet.resolveDpnsName(name)
            return DashSdkMarshal.orNull(identityId.map(DashSdkMarshal.hex))
        }
    }

    @objc(searchNames:walletId:prefix:limit:resolve:reject:)
    public func searchNames(
        _ managerId: String,
        walletId: String,
        prefix: String,
        limit: Double,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let count = try DashSdkMarshal.uint32(limit, field: "limit")
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            let results = try await wallet.searchDpnsNames(prefix: prefix, limit: count)
            return results.map { result -> [String: Any] in
                ["fullName": result.fullName, "identityId": DashSdkMarshal.hex(result.identityId)]
            }
        }
    }

    // MARK: - Profiles

    @objc(getOwnProfile:walletId:identityId:resolve:reject:)
    public func getOwnProfile(
        _ managerId: String,
        walletId: String,
        identityId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let identityBytes = try DashSdkMarshal.id(identityId, field: "identityId")
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            let profile = try wallet.getDashPayProfile(identityId: identityBytes)
            return DashSdkMarshal.orNull(profile.map(DashSdkMarshal.profile))
        }
    }

    @objc(getContactProfile:walletId:ownerIdentityId:contactIdentityId:resolve:reject:)
    public func getContactProfile(
        _ managerId: String,
        walletId: String,
        ownerIdentityId: String,
        contactIdentityId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let owner = try DashSdkMarshal.id(ownerIdentityId, field: "ownerIdentityId")
            let contact = try DashSdkMarshal.id(contactIdentityId, field: "contactIdentityId")
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            let profile = try wallet.getContactProfile(ownerIdentityId: owner, contactIdentityId: contact)
            return DashSdkMarshal.orNull(profile.map(DashSdkMarshal.profile))
        }
    }

    /// Not available in this version. Once the Swift SDK has the typed,
    /// proved profile read (dashpay/platform#7149), this forwards to
    /// `PlatformWalletManager.fetchDashPayProfile(identityId:)`:
    ///
    ///     let identityBytes = try DashSdkMarshal.id(identityId, field: "identityId")
    ///     let profile = try await registry.entry(managerId).manager.fetchDashPayProfile(
    ///         identityId: identityBytes)
    ///     return DashSdkMarshal.orNull(profile.map(DashSdkMarshal.profile))
    @objc(fetchProfile:identityId:resolve:reject:)
    public func fetchProfile(
        _ managerId: String,
        identityId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { _ in
            throw DashSdkBridgeError(
                "fetchProfile is not available in this version: the Swift SDK has no "
                    + "PlatformWalletManager.fetchDashPayProfile(identityId:) yet")
        }
    }

    @objc(paymentAddressString:bytes:network:resolve:reject:)
    public func paymentAddressString(
        _ kind: String,
        bytes: String,
        network: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { _ in
            let addressKind = try DashSdkMarshal.paymentAddressKind(kind)
            let data = try DashSdkMarshal.bytes(bytes, field: "bytes")
            let chain = try DashSdkMarshal.network(network)
            let text = DashPayProfile.paymentAddressString(kind: addressKind, bytes: data, network: chain)
            return DashSdkMarshal.orNull(text)
        }
    }

    // MARK: - Shielded pool

    @objc(bindShielded:walletId:accounts:resolve:reject:)
    public func bindShielded(
        _ managerId: String,
        walletId: String,
        accounts: [Any],
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        // Elements that are not numbers become `nil` and are refused below.
        let accounts = accounts.map { ($0 as? NSNumber)?.doubleValue }
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let accountNumbers = try DashSdkMarshal.uint32s(accounts, field: "accounts")
            try registry.entry(managerId).manager.bindShielded(
                walletId: walletBytes, resolver: MnemonicResolver(), accounts: accountNumbers)
            return nil
        }
    }

    @objc(startShieldedSync:resolve:reject:)
    public func startShieldedSync(
        _ managerId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            try registry.entry(managerId).manager.startShieldedSync()
            return nil
        }
    }

    @objc(stopShieldedSync:resolve:reject:)
    public func stopShieldedSync(
        _ managerId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            // The async overload: it waits for the pass to drain off the
            // main thread.
            try await registry.entry(managerId).manager.stopShieldedSync()
            return nil
        }
    }

    @objc(setShieldedSyncInterval:seconds:resolve:reject:)
    public func setShieldedSyncInterval(
        _ managerId: String,
        seconds: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let interval = try DashSdkMarshal.uint64(seconds, field: "seconds")
            try registry.entry(managerId).manager.setShieldedSyncInterval(seconds: interval)
            return nil
        }
    }

    @objc(syncShieldedNow:resolve:reject:)
    public func syncShieldedNow(
        _ managerId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            try await registry.entry(managerId).manager.syncShieldedNow()
            return nil
        }
    }

    @objc(shieldedBalance:walletId:resolve:reject:)
    public func shieldedBalance(
        _ managerId: String,
        walletId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let update = try registry.entry(managerId).manager.shieldedBalances[walletBytes]
            return DashSdkMarshal.orNull(update.map(DashSdkMarshal.balanceUpdate))
        }
    }

    /// The wallet's `PersistentShieldedActivity` rows, read from the
    /// manager's SwiftData container, in the order the store gives them and
    /// unfiltered beyond the wallet.
    @objc(shieldedActivity:walletId:resolve:reject:)
    public func shieldedActivity(
        _ managerId: String,
        walletId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let context = ModelContext(try registry.entry(managerId).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentShieldedActivity>(
                predicate: #Predicate { $0.walletId == walletBytes }))
            return rows.map(DashSdkMarshal.activityEntry)
        }
    }

    @objc(shieldedDefaultAddress:walletId:account:resolve:reject:)
    public func shieldedDefaultAddress(
        _ managerId: String,
        walletId: String,
        account: Double,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let accountNumber = try DashSdkMarshal.uint32(account, field: "account")
            let address = try registry.entry(managerId).manager.shieldedDefaultAddress(
                walletId: walletBytes, account: accountNumber)
            return DashSdkMarshal.orNull(address.map(DashSdkMarshal.hex))
        }
    }

    @objc(prepareShieldedIdentityAddress:walletId:identityId:resolve:reject:)
    public func prepareShieldedIdentityAddress(
        _ managerId: String,
        walletId: String,
        identityId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let identityBytes = try DashSdkMarshal.id(identityId, field: "identityId")
            let address = try await registry.entry(managerId).manager.prepareShieldedIdentityAddress(
                walletId: walletBytes, identityId: identityBytes, resolver: MnemonicResolver())
            return DashSdkMarshal.hex(address)
        }
    }

    @objc(shieldedIdentityBalance:walletId:identityId:resolve:reject:)
    public func shieldedIdentityBalance(
        _ managerId: String,
        walletId: String,
        identityId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let identityBytes = try DashSdkMarshal.id(identityId, field: "identityId")
            let balance = try await registry.entry(managerId).manager.shieldedIdentityBalance(
                walletId: walletBytes, identityId: identityBytes)
            return DashSdkMarshal.identityBalance(balance)
        }
    }

    /// The Swift SDK's parser is static; the manager id is not used on iOS.
    @objc(parseShieldedTipAmount:text:resolve:reject:)
    public func parseShieldedTipAmount(
        _ managerId: String,
        text: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { _ in
            DashSdkMarshal.decimal(try PlatformWalletManager.parseShieldedTipAmount(text))
        }
    }

    @objc(reviewShieldedTip:walletId:username:contactIdentityId:resolve:reject:)
    public func reviewShieldedTip(
        _ managerId: String,
        walletId: String,
        username: String,
        contactIdentityId: String?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let contact = try DashSdkMarshal.optionalId(contactIdentityId, field: "contactIdentityId")
            let review = try await registry.entry(managerId).manager.reviewShieldedTip(
                walletId: walletBytes, username: username, contactIdentityId: contact)
            return DashSdkMarshal.tipReview(review)
        }
    }

    @objc(sendShieldedTip:walletId:sourceKind:sourceIdentityId:sourceAccount:username:expectedRecipientIdentityId:expectedRecipientAddress:contactIdentityId:amount:memo:resolve:reject:)
    public func sendShieldedTip(
        _ managerId: String,
        walletId: String,
        sourceKind: String,
        sourceIdentityId: String?,
        sourceAccount: NSNumber?,
        username: String,
        expectedRecipientIdentityId: String,
        expectedRecipientAddress: String,
        contactIdentityId: String?,
        amount: String,
        memo: String?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        let sourceAccount = sourceAccount?.doubleValue
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let source = try DashSdkMarshal.tipSource(
                kind: sourceKind, identityId: sourceIdentityId, account: sourceAccount)
            let expectedRecipient = ShieldedTipRecipient(
                identityId: try DashSdkMarshal.id(
                    expectedRecipientIdentityId, field: "expectedRecipient.identityId"),
                address: try DashSdkMarshal.shieldedAddress(
                    expectedRecipientAddress, field: "expectedRecipient.address"))
            let contact = try DashSdkMarshal.optionalId(contactIdentityId, field: "contactIdentityId")
            let credits = try DashSdkMarshal.uint64(amount, field: "amount")
            try await registry.entry(managerId).manager.sendShieldedTip(
                walletId: walletBytes,
                source: source,
                username: username,
                expectedRecipient: expectedRecipient,
                contactIdentityId: contact,
                amount: credits,
                memo: memo,
                resolver: MnemonicResolver())
            return nil
        }
    }

    @objc(shieldedTransfer:walletId:account:recipient:amount:memo:resolve:reject:)
    public func shieldedTransfer(
        _ managerId: String,
        walletId: String,
        account: Double,
        recipient: String,
        amount: String,
        memo: String?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let accountNumber = try DashSdkMarshal.uint32(account, field: "account")
            let recipientBytes = try DashSdkMarshal.shieldedAddress(recipient, field: "recipient")
            let credits = try DashSdkMarshal.uint64(amount, field: "amount")
            try await registry.entry(managerId).manager.shieldedTransfer(
                walletId: walletBytes,
                resolver: MnemonicResolver(),
                account: accountNumber,
                recipientRaw43: recipientBytes,
                amount: credits,
                memo: memo)
            return nil
        }
    }

    @objc(shieldFromPlatformAddress:walletId:shieldedAccount:paymentAccount:amount:resolve:reject:)
    public func shieldFromPlatformAddress(
        _ managerId: String,
        walletId: String,
        shieldedAccount: Double,
        paymentAccount: Double,
        amount: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let shielded = try DashSdkMarshal.uint32(shieldedAccount, field: "shieldedAccount")
            let payment = try DashSdkMarshal.uint32(paymentAccount, field: "paymentAccount")
            let credits = try DashSdkMarshal.uint64(amount, field: "amount")
            let entry = try registry.entry(managerId)
            try await entry.manager.shieldedShield(
                walletId: walletBytes,
                shieldedAccount: shielded,
                paymentAccount: payment,
                amount: credits,
                addressSigner: KeychainSigner(modelContainer: entry.modelContainer, network: entry.network))
            return nil
        }
    }

    @objc(shieldFromIdentity:walletId:shieldedAccount:identityId:amount:resolve:reject:)
    public func shieldFromIdentity(
        _ managerId: String,
        walletId: String,
        shieldedAccount: Double,
        identityId: String,
        amount: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let shielded = try DashSdkMarshal.uint32(shieldedAccount, field: "shieldedAccount")
            let identityBytes = try DashSdkMarshal.id(identityId, field: "identityId")
            let credits = try DashSdkMarshal.uint64(amount, field: "amount")
            let entry = try registry.entry(managerId)
            let balance = try await entry.manager.shieldedShieldFromIdentity(
                walletId: walletBytes,
                shieldedAccount: shielded,
                identityId: identityBytes,
                amount: credits,
                identitySigner: KeychainSigner(modelContainer: entry.modelContainer, network: entry.network))
            return DashSdkMarshal.decimal(balance)
        }
    }

    // MARK: - DashPay sync

    /// Starts the recurring DashPay sync with the SDK's interval. The module
    /// never starts it by itself.
    @objc(startDashPaySync:resolve:reject:)
    public func startDashPaySync(
        _ managerId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            try registry.entry(managerId).manager.startDashPaySync()
            return nil
        }
    }

    @objc(stopDashPaySync:resolve:reject:)
    public func stopDashPaySync(
        _ managerId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            try registry.entry(managerId).manager.stopDashPaySync()
            return nil
        }
    }

    @objc(setDashPaySyncInterval:seconds:resolve:reject:)
    public func setDashPaySyncInterval(
        _ managerId: String,
        seconds: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let interval = try DashSdkMarshal.uint64(seconds, field: "seconds")
            try registry.entry(managerId).manager.setDashPaySyncInterval(seconds: interval)
            return nil
        }
    }

    @objc(dashPaySyncNow:resolve:reject:)
    public func dashPaySyncNow(
        _ managerId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let summary = try await registry.entry(managerId).manager.dashPaySyncNow()
            return DashSdkMarshal.dashPaySyncSummary(summary)
        }
    }

    // MARK: - Contacts

    @objc(sendContactRequest:walletId:senderId:recipientId:accountLabel:autoAcceptProof:resolve:reject:)
    public func sendContactRequest(
        _ managerId: String,
        walletId: String,
        senderId: String,
        recipientId: String,
        accountLabel: String?,
        autoAcceptProof: String?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let sender = try DashSdkMarshal.id(senderId, field: "senderId")
            let recipient = try DashSdkMarshal.id(recipientId, field: "recipientId")
            let proof = try DashSdkMarshal.optionalBytes(autoAcceptProof, field: "autoAcceptProof")
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, walletBytes)
            _ = try await wallet.sendContactRequest(
                senderIdentityId: sender,
                recipientIdentityId: recipient,
                accountLabel: accountLabel,
                autoAcceptProof: proof,
                signer: KeychainSigner(modelContainer: entry.modelContainer, network: entry.network))
            return nil
        }
    }

    @objc(sendPrivateContactRequest:walletId:account:senderId:recipientId:accountLabel:autoAcceptProof:resolve:reject:)
    public func sendPrivateContactRequest(
        _ managerId: String,
        walletId: String,
        account: Double,
        senderId: String,
        recipientId: String,
        accountLabel: String?,
        autoAcceptProof: String?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let accountNumber = try DashSdkMarshal.uint32(account, field: "account")
            let sender = try DashSdkMarshal.id(senderId, field: "senderId")
            let recipient = try DashSdkMarshal.id(recipientId, field: "recipientId")
            let proof = try DashSdkMarshal.optionalBytes(autoAcceptProof, field: "autoAcceptProof")
            let entry = try registry.entry(managerId)
            _ = try await entry.manager.sendPrivateContactRequest(
                walletId: walletBytes,
                resolver: MnemonicResolver(),
                account: accountNumber,
                senderIdentityId: sender,
                recipientIdentityId: recipient,
                accountLabel: accountLabel,
                autoAcceptProof: proof,
                signer: KeychainSigner(modelContainer: entry.modelContainer, network: entry.network))
            return nil
        }
    }

    @objc(syncContactRequests:walletId:resolve:reject:)
    public func syncContactRequests(
        _ managerId: String,
        walletId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            _ = try await wallet.syncContactRequests()
            return nil
        }
    }

    @objc(syncPrivateContactRequests:walletId:maxPages:resolve:reject:)
    public func syncPrivateContactRequests(
        _ managerId: String,
        walletId: String,
        maxPages: NSNumber?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        let maxPages = maxPages?.doubleValue
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let pages = try maxPages.map { try DashSdkMarshal.uint32($0, field: "maxPages") }
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            let result: PrivateContactSyncResult
            if let pages {
                result = try await wallet.syncPrivateContactRequests(maxPages: pages)
            } else {
                result = try await wallet.syncPrivateContactRequests()
            }
            return DashSdkMarshal.privateSyncReport(result)
        }
    }

    @objc(contactLists:walletId:identityId:resolve:reject:)
    public func contactLists(
        _ managerId: String,
        walletId: String,
        identityId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let identityBytes = try DashSdkMarshal.id(identityId, field: "identityId")
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            let identity = try wallet.managedIdentity(identityId: identityBytes)
            return [
                "incoming": DashSdkMarshal.hexList(try identity.getIncomingContactRequestIds()),
                "outgoing": DashSdkMarshal.hexList(try identity.getSentContactRequestIds()),
                "established": DashSdkMarshal.hexList(try identity.getEstablishedContactIds()),
            ]
        }
    }

    @objc(acceptContactRequest:walletId:ourIdentityId:senderIdentityId:account:resolve:reject:)
    public func acceptContactRequest(
        _ managerId: String,
        walletId: String,
        ourIdentityId: String,
        senderIdentityId: String,
        account: Double,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let ours = try DashSdkMarshal.id(ourIdentityId, field: "ourIdentityId")
            let sender = try DashSdkMarshal.id(senderIdentityId, field: "senderIdentityId")
            let accountNumber = try DashSdkMarshal.uint32(account, field: "account")
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, walletBytes)
            guard let request = try wallet.managedIdentity(identityId: ours)
                .getIncomingContactRequest(senderId: sender)
            else {
                throw DashSdkBridgeError(
                    "the wallet holds no incoming contact request from \(senderIdentityId) to \(ourIdentityId)")
            }
            _ = try await entry.manager.acceptContactRequestReplyingInKind(
                walletId: walletBytes,
                resolver: MnemonicResolver(),
                account: accountNumber,
                request: request,
                signer: KeychainSigner(modelContainer: entry.modelContainer, network: entry.network))
            return nil
        }
    }

    @objc(privateContact:walletId:ourIdentityId:contactIdentityId:resolve:reject:)
    public func privateContact(
        _ managerId: String,
        walletId: String,
        ourIdentityId: String,
        contactIdentityId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let ours = try DashSdkMarshal.id(ourIdentityId, field: "ourIdentityId")
            let contact = try DashSdkMarshal.id(contactIdentityId, field: "contactIdentityId")
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            let info = try wallet.managedIdentity(identityId: ours).privateContact(contactId: contact)
            return DashSdkMarshal.orNull(info.map(DashSdkMarshal.privateContact))
        }
    }

    @objc(reserveContactPaymentAddress:walletId:fromIdentityId:toContactIdentityId:resolve:reject:)
    public func reserveContactPaymentAddress(
        _ managerId: String,
        walletId: String,
        fromIdentityId: String,
        toContactIdentityId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let from = try DashSdkMarshal.id(fromIdentityId, field: "fromIdentityId")
            let to = try DashSdkMarshal.id(toContactIdentityId, field: "toContactIdentityId")
            let wallet = try registry.wallet(try registry.entry(managerId), walletBytes)
            return try await wallet.reserveDashPayPaymentAddress(fromIdentityId: from, toContactIdentityId: to)
        }
    }
}
