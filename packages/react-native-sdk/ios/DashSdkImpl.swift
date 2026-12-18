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
/// converts them to the Swift SDK's types (`DashSdkMarshal`), makes the SDK
/// call on the main actor, where `PlatformWalletManager` lives, and resolves
/// with the result converted back, or rejects as `DashSdkErrors` describes.
/// It decides nothing: no validation the SDK does, no defaults, no retries,
/// no caching. A value from JavaScript that does not convert is refused with
/// a `bridge` error before the SDK is called.
@objc(DashSdkImpl)
public final class DashSdkImpl: NSObject, Sendable {
    private let token = UUID()

    /// `emit` delivers one `NativeEvent` to JavaScript.
    @objc public init(emit: @escaping @Sendable (NSDictionary) -> Void) {
        super.init()
        let token = self.token
        Task { @MainActor in
            DashSdkRegistry.shared.attach(token: token, emit: emit)
        }
    }

    /// The module is going away: shut every manager down.
    @objc public func invalidate() {
        let token = self.token
        Task { @MainActor in
            DashSdkRegistry.shared.invalidate(token: token)
        }
    }

    /// Runs `body` on the main actor and settles the promise with its result
    /// (`nil` resolves `undefined`, `NSNull` resolves `null`) or its error.
    private func run(
        _ resolve: @escaping DashSdkResolve,
        _ reject: @escaping DashSdkReject,
        _ body: @escaping @Sendable @MainActor (DashSdkRegistry) async throws -> Any?
    ) {
        Task { @MainActor in
            do {
                resolve(try await body(DashSdkRegistry.shared))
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
            try await registry.open(
                network: try DashSdkMarshal.network(network),
                contextProvider: try DashSdkMarshal.contextProvider(contextProvider),
                storePath: iosStorePath)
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
            let entry = try registry.entry(managerId)
            let wallet = try await entry.manager.createWallet(
                mnemonic: mnemonic,
                network: entry.network,
                name: name,
                birthHeight: try birthHeight.map { try DashSdkMarshal.uint32($0, field: "birthHeight") })
            do {
                try Self.storeWalletMnemonic(mnemonic, for: wallet.walletId)
            } catch {
                // A wallet that cannot sign is not left behind: it is removed,
                // and the storage error is what the caller gets, whether or
                // not the removal succeeded.
                try? entry.manager.deleteWallet(walletId: wallet.walletId)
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
            try registry.entry(managerId).manager.deleteWallet(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"))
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
            let entry = try registry.entry(managerId)
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            let found = try await wallet.discoverIdentities(
                startIndex: try startIndex.map { try DashSdkMarshal.uint32($0, field: "startIndex") },
                gapLimit: try gapLimit.map { try DashSdkMarshal.uint32($0, field: "gapLimit") })
            return DashSdkMarshal.hexList(found)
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            let results = try await wallet.searchDpnsNames(
                prefix: prefix, limit: try DashSdkMarshal.uint32(limit, field: "limit"))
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            let profile = try wallet.getDashPayProfile(
                identityId: try DashSdkMarshal.id(identityId, field: "identityId"))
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            let profile = try wallet.getContactProfile(
                ownerIdentityId: try DashSdkMarshal.id(ownerIdentityId, field: "ownerIdentityId"),
                contactIdentityId: try DashSdkMarshal.id(contactIdentityId, field: "contactIdentityId"))
            return DashSdkMarshal.orNull(profile.map(DashSdkMarshal.profile))
        }
    }

    /// Not available in this version. Once the Swift SDK has the typed,
    /// proved profile read (dashpay/platform#7149), this forwards to
    /// `PlatformWalletManager.fetchDashPayProfile(identityId:)`:
    ///
    ///     let profile = try await registry.entry(managerId).manager.fetchDashPayProfile(
    ///         identityId: try DashSdkMarshal.id(identityId, field: "identityId"))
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
            let text = DashPayProfile.paymentAddressString(
                kind: try DashSdkMarshal.paymentAddressKind(kind),
                bytes: try DashSdkMarshal.bytes(bytes, field: "bytes"),
                network: try DashSdkMarshal.network(network))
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
            try registry.entry(managerId).manager.bindShielded(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                resolver: MnemonicResolver(),
                accounts: try DashSdkMarshal.uint32s(accounts, field: "accounts"))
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
            try registry.entry(managerId).manager.setShieldedSyncInterval(
                seconds: try DashSdkMarshal.uint64(seconds, field: "seconds"))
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
            let entry = try registry.entry(managerId)
            let update = entry.manager.shieldedBalances[try DashSdkMarshal.id(walletId, field: "walletId")]
            return DashSdkMarshal.orNull(update.map(DashSdkMarshal.balanceUpdate))
        }
    }

    /// The wallet's `PersistentShieldedActivity` rows, read from the
    /// manager's SwiftData container, unordered and unfiltered beyond the
    /// wallet.
    @objc(shieldedActivity:walletId:resolve:reject:)
    public func shieldedActivity(
        _ managerId: String,
        walletId: String,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        run(resolve, reject) { registry in
            let entry = try registry.entry(managerId)
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let context = ModelContext(entry.modelContainer)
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
            let address = try registry.entry(managerId).manager.shieldedDefaultAddress(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                account: try DashSdkMarshal.uint32(account, field: "account"))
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
            let address = try await registry.entry(managerId).manager.prepareShieldedIdentityAddress(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                identityId: try DashSdkMarshal.id(identityId, field: "identityId"),
                resolver: MnemonicResolver())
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
            let balance = try await registry.entry(managerId).manager.shieldedIdentityBalance(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                identityId: try DashSdkMarshal.id(identityId, field: "identityId"))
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
            let review = try await registry.entry(managerId).manager.reviewShieldedTip(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                username: username,
                contactIdentityId: try DashSdkMarshal.optionalId(contactIdentityId, field: "contactIdentityId"))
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
            let source = try DashSdkMarshal.tipSource(
                kind: sourceKind, identityId: sourceIdentityId, account: sourceAccount)
            let expectedRecipient = ShieldedTipRecipient(
                identityId: try DashSdkMarshal.id(
                    expectedRecipientIdentityId, field: "expectedRecipient.identityId"),
                address: try DashSdkMarshal.shieldedAddress(
                    expectedRecipientAddress, field: "expectedRecipient.address"))
            try await registry.entry(managerId).manager.sendShieldedTip(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                source: source,
                username: username,
                expectedRecipient: expectedRecipient,
                contactIdentityId: try DashSdkMarshal.optionalId(contactIdentityId, field: "contactIdentityId"),
                amount: try DashSdkMarshal.uint64(amount, field: "amount"),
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
            try await registry.entry(managerId).manager.shieldedTransfer(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                resolver: MnemonicResolver(),
                account: try DashSdkMarshal.uint32(account, field: "account"),
                recipientRaw43: try DashSdkMarshal.shieldedAddress(recipient, field: "recipient"),
                amount: try DashSdkMarshal.uint64(amount, field: "amount"),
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
            let entry = try registry.entry(managerId)
            try await entry.manager.shieldedShield(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                shieldedAccount: try DashSdkMarshal.uint32(shieldedAccount, field: "shieldedAccount"),
                paymentAccount: try DashSdkMarshal.uint32(paymentAccount, field: "paymentAccount"),
                amount: try DashSdkMarshal.uint64(amount, field: "amount"),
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
            let entry = try registry.entry(managerId)
            let balance = try await entry.manager.shieldedShieldFromIdentity(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                shieldedAccount: try DashSdkMarshal.uint32(shieldedAccount, field: "shieldedAccount"),
                identityId: try DashSdkMarshal.id(identityId, field: "identityId"),
                amount: try DashSdkMarshal.uint64(amount, field: "amount"),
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
            try registry.entry(managerId).manager.setDashPaySyncInterval(
                seconds: try DashSdkMarshal.uint64(seconds, field: "seconds"))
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            _ = try await wallet.sendContactRequest(
                senderIdentityId: try DashSdkMarshal.id(senderId, field: "senderId"),
                recipientIdentityId: try DashSdkMarshal.id(recipientId, field: "recipientId"),
                accountLabel: accountLabel,
                autoAcceptProof: try DashSdkMarshal.optionalBytes(autoAcceptProof, field: "autoAcceptProof"),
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
            let entry = try registry.entry(managerId)
            _ = try await entry.manager.sendPrivateContactRequest(
                walletId: try DashSdkMarshal.id(walletId, field: "walletId"),
                resolver: MnemonicResolver(),
                account: try DashSdkMarshal.uint32(account, field: "account"),
                senderIdentityId: try DashSdkMarshal.id(senderId, field: "senderId"),
                recipientIdentityId: try DashSdkMarshal.id(recipientId, field: "recipientId"),
                accountLabel: accountLabel,
                autoAcceptProof: try DashSdkMarshal.optionalBytes(autoAcceptProof, field: "autoAcceptProof"),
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            let result: PrivateContactSyncResult
            if let maxPages {
                result = try await wallet.syncPrivateContactRequests(
                    maxPages: try DashSdkMarshal.uint32(maxPages, field: "maxPages"))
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            let identity = try wallet.managedIdentity(
                identityId: try DashSdkMarshal.id(identityId, field: "identityId"))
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
            let entry = try registry.entry(managerId)
            let walletBytes = try DashSdkMarshal.id(walletId, field: "walletId")
            let wallet = try registry.wallet(entry, walletBytes)
            let identity = try wallet.managedIdentity(
                identityId: try DashSdkMarshal.id(ourIdentityId, field: "ourIdentityId"))
            guard let request = try identity.getIncomingContactRequest(
                senderId: try DashSdkMarshal.id(senderIdentityId, field: "senderIdentityId"))
            else {
                throw DashSdkBridgeError(
                    "the wallet holds no incoming contact request from \(senderIdentityId) to \(ourIdentityId)")
            }
            _ = try await entry.manager.acceptContactRequestReplyingInKind(
                walletId: walletBytes,
                resolver: MnemonicResolver(),
                account: try DashSdkMarshal.uint32(account, field: "account"),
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            let identity = try wallet.managedIdentity(
                identityId: try DashSdkMarshal.id(ourIdentityId, field: "ourIdentityId"))
            let info = try identity.privateContact(
                contactId: try DashSdkMarshal.id(contactIdentityId, field: "contactIdentityId"))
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
            let entry = try registry.entry(managerId)
            let wallet = try registry.wallet(entry, try DashSdkMarshal.id(walletId, field: "walletId"))
            return try await wallet.reserveDashPayPaymentAddress(
                fromIdentityId: try DashSdkMarshal.id(fromIdentityId, field: "fromIdentityId"),
                toContactIdentityId: try DashSdkMarshal.id(toContactIdentityId, field: "toContactIdentityId"))
        }
    }
}
