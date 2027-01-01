import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdk`, for its
/// Objective-C++ class only (`ios/DashSdk.mm`); hosts call the Swift SDK
/// directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdk.ts` first, then makes one SDK call on the main
/// actor. Unlike the area modules, which find a manager process-wide
/// (`DashSdkCalls.entry`), this module looks up only the managers its own
/// instance opened, in its `DashSdkRegistry`.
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

    /// `DashSdkCalls.run` with this instance's registry.
    private func run(
        _ resolve: @escaping DashSdkResolve,
        _ reject: @escaping DashSdkReject,
        _ body: @escaping @Sendable @MainActor (DashSdkRegistry) async throws -> Any?
    ) {
        let registry = self.registry
        DashSdkCalls.run(resolve, reject) {
            try await body(registry)
        }
    }

    // MARK: - Setup

    @objc(openManager:resolve:reject:)
    public func openManager(_ options: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkArguments.object(options, "options")
            // Android only; checked for its type, not used on iOS.
            _ = try given.optionalString("androidKeySecurityPolicy")
            let network = try DashSdkMarshal.network(try given.string("network"), "options.network")
            return (
                network: network,
                devnet: try DashSdkMarshal.devnet(given, network: network),
                provider: try DashSdkMarshal.contextProvider(
                    try given.optionalString("contextProvider"), "options.contextProvider"),
                storePath: try given.optionalString("iosStorePath"),
                storesPostQuantumAddresses: try given.optionalBoolean("storesPostQuantumAddresses"))
        }) else { return }
        run(resolve, reject) { registry in
            try await registry.open(
                network: input.network, devnet: input.devnet,
                contextProvider: input.provider, storePath: input.storePath,
                storesPostQuantumAddresses: input.storesPostQuantumAddresses)
        }
    }

    @objc(closeManager:resolve:reject:)
    public func closeManager(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else { return }
        run(resolve, reject) { registry in
            try await registry.close(manager)
            return nil
        }
    }

    @objc(configureShielded:dbPath:resolve:reject:)
    public func configureShielded(
        _ managerId: Any?, dbPath: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             dbPath: try DashSdkArguments.string(dbPath, "dbPath"))
        }) else { return }
        run(resolve, reject) { registry in
            try registry.entry(input.manager).manager.configureShielded(dbPath: input.dbPath)
            return nil
        }
    }

    @objc(loadWallets:resolve:reject:)
    public func loadWallets(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else { return }
        run(resolve, reject) { registry in
            let wallets = try await registry.entry(manager).manager.loadFromPersistor()
            return DashSdkMarshal.hexList(wallets.map(\.walletId))
        }
    }

    @objc(createWallet:options:resolve:reject:)
    public func createWallet(
        _ managerId: Any?, options: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkArguments.object(options, "options")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                mnemonic: try given.string("mnemonic"),
                mnemonicStorage: try DashSdkMarshal.mnemonicStorage(
                    try given.optionalString("mnemonicStorage"), "options.mnemonicStorage"),
                name: try given.optionalString("name"),
                birthHeight: try given.optionalNumber("birthHeight"))
        }) else { return }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            // A host-held phrase is held by the SDK's create itself, inside
            // the operation the manager's shutdown waits for: a create that
            // overlaps `closeManager` either sees the shutdown and holds
            // nothing, or holds for a loaded wallet whose phrase the
            // shutdown then forgets. Either way the wallet id is returned.
            let wallet = try await entry.manager.createWallet(
                mnemonic: input.mnemonic, network: entry.network, name: input.name,
                birthHeight: input.birthHeight, holdMnemonic: input.mnemonicStorage == .hostHeld)
            if input.mnemonicStorage == .stored {
                do {
                    try Self.storeWalletMnemonic(input.mnemonic, for: wallet.walletId)
                } catch {
                    // A wallet that cannot sign is not left behind. The
                    // removal is the SDK's synchronous `deleteWallet`, which
                    // refuses to run beside another native operation in
                    // flight; when it fails, the caller is told the wallet
                    // may remain.
                    do {
                        try entry.manager.deleteWallet(walletId: wallet.walletId)
                    } catch let removalError {
                        throw DashSdkWalletRemovalFailed(storageError: error, removalError: removalError)
                    }
                    throw error
                }
            }
            return DashSdkMarshal.hex(wallet.walletId)
        }
    }

    /// Stores the mnemonic of a wallet `createWallet` just created with
    /// `mnemonicStorage: 'stored'` (`MnemonicStorage` in `src/types.ts`) in
    /// the Keychain under its wallet id, which every later app start reads.
    /// The Swift SDK's `createWallet` does not store it, and every later call
    /// that derives from the seed (signing, the first shielded bind, contact
    /// request crypto) reads it back through `MnemonicResolver`. The SDK's
    /// `deleteWallet` removes it with the wallet.
    ///
    /// `hostHeld` is not kept here: the SDK's `createWallet(holdMnemonic:)`
    /// holds it in this process's memory, for a host wallet that keeps the
    /// mnemonic in its own encrypted store and hands it over again after
    /// each start (`unlockWalletWithMnemonic`). This is the one place the module stores a
    /// mnemonic.
    private static func storeWalletMnemonic(_ mnemonic: String, for walletId: Data) throws {
        try WalletStorage().storeMnemonic(mnemonic, for: walletId)
    }

    @objc(unlockWalletWithMnemonic:walletId:mnemonic:resolve:reject:)
    public func unlockWalletWithMnemonic(
        _ managerId: Any?, walletId: Any?, mnemonic: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, mnemonic: try DashSdkArguments.string(mnemonic, "mnemonic"))
        }) else { return }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            try entry.manager.unlockWallet(wallet, mnemonic: input.mnemonic)
            return nil
        }
    }

    @objc(lockWallet:walletId:resolve:reject:)
    public func lockWallet(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else { return }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            entry.manager.lockWallet(walletId: wallet.walletId)
            return nil
        }
    }

    @objc(deleteWallet:walletId:resolve:reject:)
    public func deleteWallet(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             wallet: try DashSdkArguments.id(try DashSdkArguments.string(walletId, "walletId"), "walletId"))
        }) else { return }
        run(resolve, reject) { registry in
            try registry.entry(input.manager).manager.deleteWallet(walletId: input.wallet)
            return nil
        }
    }

    @objc(walletIdentityIds:walletId:resolve:reject:)
    public func walletIdentityIds(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else { return }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            // Every manager the module opens has a model container, so it
            // always has a persistence handler.
            guard let persistence = entry.manager.persistence else {
                throw DashSdkBridgeError("manager \(input.manager) has no persistence handler")
            }
            return DashSdkMarshal.hexList(try persistence.identityIdsForWallet(walletId: input.wallet))
        }
    }

    @objc(discoverIdentities:walletId:options:resolve:reject:)
    public func discoverIdentities(
        _ managerId: Any?,
        walletId: Any?,
        options: Any?,
        resolve: @escaping DashSdkResolve,
        reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(options, "options")
            return (
                manager: ids.manager, wallet: ids.wallet,
                startIndex: try given.optionalNumber("startIndex"),
                gapLimit: try given.optionalNumber("gapLimit"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            let found = try await wallet.discoverIdentities(startIndex: input.startIndex, gapLimit: input.gapLimit)
            return DashSdkMarshal.hexList(found)
        }
    }

    // MARK: - Names

    @objc(resolveName:walletId:name:resolve:reject:)
    public func resolveName(
        _ managerId: Any?, walletId: Any?, name: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, name: try DashSdkArguments.string(name, "name"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            let identityId = try await wallet.resolveDpnsName(input.name)
            return DashSdkMarshal.orNull(identityId.map(DashSdkMarshal.hex))
        }
    }

    @objc(searchNames:walletId:prefix:limit:resolve:reject:)
    public func searchNames(
        _ managerId: Any?, walletId: Any?, prefix: Any?, limit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                prefix: try DashSdkArguments.string(prefix, "prefix"),
                limit: try DashSdkArguments.number(limit, "limit"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            let results = try await wallet.searchDpnsNames(prefix: input.prefix, limit: input.limit)
            return results.map { result -> [String: Any] in
                ["fullName": result.fullName, "identityId": DashSdkMarshal.hex(result.identityId)]
            }
        }
    }

    // MARK: - Profiles

    @objc(getOwnProfile:walletId:identityId:resolve:reject:)
    public func getOwnProfile(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            let profile = try wallet.getDashPayProfile(identityId: input.identity)
            return DashSdkMarshal.orNull(profile.map(DashSdkMarshal.profile))
        }
    }

    @objc(getContactProfile:walletId:ownerIdentityId:contactIdentityId:resolve:reject:)
    public func getContactProfile(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, contactIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
                contact: try DashSdkCalls.id(contactIdentityId, "contactIdentityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            let profile = try wallet.getContactProfile(ownerIdentityId: input.owner, contactIdentityId: input.contact)
            return DashSdkMarshal.orNull(profile.map(DashSdkMarshal.profile))
        }
    }

    @objc(fetchProfile:identityId:resolve:reject:)
    public func fetchProfile(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let profile = try await registry.entry(input.manager).manager.fetchDashPayProfile(
                identityId: input.identity)
            return DashSdkMarshal.orNull(profile.map(DashSdkMarshal.profile))
        }
    }

    @objc(paymentAddressString:bytes:network:resolve:reject:)
    public func paymentAddressString(
        _ kind: Any?, bytes: Any?, network: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (kind: try DashSdkMarshal.paymentAddressKind(try DashSdkArguments.string(kind, "kind"), "kind"),
             bytes: try DashSdkArguments.bytes(try DashSdkArguments.string(bytes, "bytes"), "bytes"),
             network: try DashSdkMarshal.network(try DashSdkArguments.string(network, "network"), "network"))
        }) else { return }
        run(resolve, reject) { _ in
            DashSdkMarshal.orNull(DashPayProfile.paymentAddressString(
                kind: input.kind, bytes: input.bytes, network: input.network))
        }
    }

    // MARK: - Shielded pool

    @objc(bindShielded:walletId:accounts:resolve:reject:)
    public func bindShielded(
        _ managerId: Any?, walletId: Any?, accounts: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet,
                    accounts: try DashSdkArguments.numbers(accounts, "accounts"))
        }) else { return }
        run(resolve, reject) { registry in
            try registry.entry(input.manager).manager.bindShielded(
                walletId: input.wallet, resolver: MnemonicResolver(), accounts: input.accounts)
            return nil
        }
    }

    @objc(startShieldedSync:resolve:reject:)
    public func startShieldedSync(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else { return }
        run(resolve, reject) { registry in
            try registry.entry(manager).manager.startShieldedSync()
            return nil
        }
    }

    @objc(stopShieldedSync:resolve:reject:)
    public func stopShieldedSync(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else { return }
        run(resolve, reject) { registry in
            // The async overload: it waits for the pass to drain off the
            // main thread.
            try await registry.entry(manager).manager.stopShieldedSync()
            return nil
        }
    }

    @objc(setShieldedSyncInterval:seconds:resolve:reject:)
    public func setShieldedSyncInterval(
        _ managerId: Any?, seconds: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             seconds: try DashSdkArguments.uint64(try DashSdkArguments.string(seconds, "seconds"), "seconds"))
        }) else { return }
        run(resolve, reject) { registry in
            try registry.entry(input.manager).manager.setShieldedSyncInterval(seconds: input.seconds)
            return nil
        }
    }

    @objc(syncShieldedNow:resolve:reject:)
    public func syncShieldedNow(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else { return }
        run(resolve, reject) { registry in
            try await registry.entry(manager).manager.syncShieldedNow()
            return nil
        }
    }

    @objc(shieldedBalance:walletId:resolve:reject:)
    public func shieldedBalance(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else { return }
        run(resolve, reject) { registry in
            let update = try registry.entry(input.manager).manager.shieldedBalances[input.wallet]
            return DashSdkMarshal.orNull(update.map(DashSdkMarshal.balanceUpdate))
        }
    }

    /// The wallet's `PersistentShieldedActivity` rows, read from the
    /// manager's SwiftData container through the model's public members, in
    /// the order the store gives them and unfiltered beyond the wallet. Each
    /// memo's text is the static `PlatformWalletManager.shieldedMemoText(_:)`.
    @objc(shieldedActivity:walletId:resolve:reject:)
    public func shieldedActivity(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else { return }
        run(resolve, reject) { registry in
            let walletBytes = input.wallet
            let context = ModelContext(try registry.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentShieldedActivity>(
                predicate: #Predicate { $0.walletId == walletBytes }))
            return rows.map(DashSdkMarshal.activityEntry)
        }
    }

    @objc(shieldedDefaultAddress:walletId:account:resolve:reject:)
    public func shieldedDefaultAddress(
        _ managerId: Any?, walletId: Any?, account: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, account: try DashSdkArguments.number(account, "account"))
        }) else { return }
        run(resolve, reject) { registry in
            let address = try registry.entry(input.manager).manager.shieldedDefaultAddress(
                walletId: input.wallet, account: input.account)
            return DashSdkMarshal.orNull(address.map(DashSdkMarshal.hex))
        }
    }

    @objc(prepareShieldedIdentityAddress:walletId:identityId:resolve:reject:)
    public func prepareShieldedIdentityAddress(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let address = try await registry.entry(input.manager).manager.prepareShieldedIdentityAddress(
                walletId: input.wallet, identityId: input.identity, resolver: MnemonicResolver())
            return DashSdkMarshal.hex(address)
        }
    }

    @objc(shieldedIdentityBalance:walletId:identityId:resolve:reject:)
    public func shieldedIdentityBalance(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let balance = try await registry.entry(input.manager).manager.shieldedIdentityBalance(
                walletId: input.wallet, identityId: input.identity)
            return DashSdkMarshal.identityBalance(balance)
        }
    }

    @objc(receivedShieldedPayments:walletId:identityId:resolve:reject:)
    public func receivedShieldedPayments(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let received = try await registry.entry(input.manager).manager.receivedShieldedPayments(
                walletId: input.wallet, identityId: input.identity)
            return DashSdkMarshal.receivedPayments(received)
        }
    }

    /// The Swift SDK's parser is static; the manager id is checked for its
    /// type and not used on iOS.
    @objc(parseShieldedTipAmount:text:resolve:reject:)
    public func parseShieldedTipAmount(
        _ managerId: Any?, text: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             text: try DashSdkArguments.string(text, "text"))
        }) else { return }
        run(resolve, reject) { _ in
            DashSdkMarshal.decimal(try PlatformWalletManager.parseShieldedTipAmount(input.text))
        }
    }

    @objc(reviewShieldedTip:walletId:source:username:contactIdentityId:resolve:reject:)
    public func reviewShieldedTip(
        _ managerId: Any?, walletId: Any?, source: Any?, username: Any?, contactIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                source: try DashSdkMarshal.tipSource(try DashSdkArguments.object(source, "source")),
                username: try DashSdkArguments.string(username, "username"),
                contact: try DashSdkArguments.optionalString(contactIdentityId, "contactIdentityId")
                    .map { try DashSdkArguments.id($0, "contactIdentityId") })
        }) else { return }
        run(resolve, reject) { registry in
            let review = try await registry.entry(input.manager).manager.reviewShieldedTip(
                walletId: input.wallet, source: input.source, username: input.username,
                contactIdentityId: input.contact)
            return DashSdkMarshal.tipReview(review)
        }
    }

    /// The arguments of `sendShieldedTip` and its `...WithWaitResult` sibling.
    private static func tipInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, source: ShieldedTipSource, username: String,
        recipient: ShieldedTipRecipient, contact: Data?, amount: UInt64, memo: String?
    ) {
        let given = try DashSdkArguments.object(args, "args")
        let recipient = try given.object("expectedRecipient")
        return (
            manager: try DashSdkArguments.string(managerId, "managerId"),
            wallet: try given.id("walletId"),
            source: try DashSdkMarshal.tipSource(try given.object("source")),
            username: try given.string("username"),
            recipient: ShieldedTipRecipient(
                identityId: try recipient.id("identityId"), address: try recipient.shieldedAddress("address")),
            contact: try given.optionalId("contactIdentityId"),
            amount: try given.uint64("amount"),
            memo: try given.optionalString("memo"))
    }

    @objc(sendShieldedTip:args:resolve:reject:)
    public func sendShieldedTip(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.tipInput(managerId, args) }) else { return }
        run(resolve, reject) { registry in
            try await registry.entry(input.manager).manager.sendShieldedTip(
                walletId: input.wallet,
                source: input.source,
                username: input.username,
                expectedRecipient: input.recipient,
                contactIdentityId: input.contact,
                amount: input.amount,
                memo: input.memo,
                resolver: MnemonicResolver())
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(sendShieldedTipWithWaitResult:args:resolve:reject:)
    public func sendShieldedTipWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.tipInput(managerId, args) }) else { return }
        run(resolve, reject) { registry in
            let evidence = try await registry.entry(input.manager).manager.sendShieldedTipWithWaitResult(
                walletId: input.wallet,
                source: input.source,
                username: input.username,
                expectedRecipient: input.recipient,
                contactIdentityId: input.contact,
                amount: input.amount,
                memo: input.memo,
                resolver: MnemonicResolver())
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedTransfer` and its `...WithWaitResult` sibling.
    private static func shieldedTransferInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, recipient: Data, amount: UInt64, memo: String?
    ) {
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: try DashSdkArguments.string(managerId, "managerId"),
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            recipient: try given.shieldedAddress("recipient"),
            amount: try given.uint64("amount"),
            memo: try given.optionalString("memo"))
    }

    @objc(shieldedTransfer:args:resolve:reject:)
    public func shieldedTransfer(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.shieldedTransferInput(managerId, args) }) else {
            return
        }
        run(resolve, reject) { registry in
            try await registry.entry(input.manager).manager.shieldedTransfer(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                recipientRaw43: input.recipient,
                amount: input.amount,
                memo: input.memo)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTransferWithWaitResult:args:resolve:reject:)
    public func shieldedTransferWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.shieldedTransferInput(managerId, args) }) else {
            return
        }
        run(resolve, reject) { registry in
            let evidence = try await registry.entry(input.manager).manager.shieldedTransferWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                recipientRaw43: input.recipient,
                amount: input.amount,
                memo: input.memo)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    @objc(shieldFromPlatformAddress:args:resolve:reject:)
    public func shieldFromPlatformAddress(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                wallet: try given.id("walletId"),
                shieldedAccount: try given.number("shieldedAccount"),
                paymentAccount: try given.number("paymentAccount"),
                amount: try given.uint64("amount"))
        }) else { return }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            let addressSigner = KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
            defer { withExtendedLifetime(addressSigner) {} }
            try await entry.manager.shieldedShieldWithP2pqkh(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                paymentAccount: input.paymentAccount,
                amount: input.amount,
                addressSigner: addressSigner)
            return nil
        }
    }

    /// The arguments of `shieldFromIdentity` and its `...WithWaitResult` sibling.
    private static func shieldFromIdentityInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, shieldedAccount: UInt32, identity: Data, amount: UInt64
    ) {
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: try DashSdkArguments.string(managerId, "managerId"),
            wallet: try given.id("walletId"),
            shieldedAccount: try given.number("shieldedAccount"),
            identity: try given.id("identityId"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldFromIdentity:args:resolve:reject:)
    public func shieldFromIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.shieldFromIdentityInput(managerId, args) }) else {
            return
        }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            // Rust holds an unretained pointer to the signer for the whole call.
            let identitySigner = KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
            defer { withExtendedLifetime(identitySigner) {} }
            let balance = try await entry.manager.shieldedShieldFromIdentity(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                identityId: input.identity,
                amount: input.amount,
                identitySigner: identitySigner)
            return DashSdkMarshal.decimal(balance)
        }
    }

    @objc(shieldFromIdentityWithWaitResult:args:resolve:reject:)
    public func shieldFromIdentityWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.shieldFromIdentityInput(managerId, args) }) else {
            return
        }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            let identitySigner = KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
            defer { withExtendedLifetime(identitySigner) {} }
            let written = try await entry.manager.shieldedShieldFromIdentityWithWaitResult(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                identityId: input.identity,
                amount: input.amount,
                identitySigner: identitySigner)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    // MARK: - DashPay sync

    /// Starts the recurring DashPay sync with the SDK's interval. The module
    /// never starts it by itself.
    @objc(startDashPaySync:resolve:reject:)
    public func startDashPaySync(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else { return }
        run(resolve, reject) { registry in
            try registry.entry(manager).manager.startDashPaySync()
            return nil
        }
    }

    @objc(stopDashPaySync:resolve:reject:)
    public func stopDashPaySync(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else { return }
        run(resolve, reject) { registry in
            try registry.entry(manager).manager.stopDashPaySync()
            return nil
        }
    }

    @objc(setDashPaySyncInterval:seconds:resolve:reject:)
    public func setDashPaySyncInterval(
        _ managerId: Any?, seconds: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             seconds: try DashSdkArguments.uint64(try DashSdkArguments.string(seconds, "seconds"), "seconds"))
        }) else { return }
        run(resolve, reject) { registry in
            try registry.entry(input.manager).manager.setDashPaySyncInterval(seconds: input.seconds)
            return nil
        }
    }

    @objc(dashPaySyncNow:resolve:reject:)
    public func dashPaySyncNow(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else { return }
        run(resolve, reject) { registry in
            let summary = try await registry.entry(manager).manager.dashPaySyncNow()
            return DashSdkMarshal.dashPaySyncSummary(summary)
        }
    }

    // MARK: - Contacts

    @objc(sendContactRequest:walletId:args:resolve:reject:)
    public func sendContactRequest(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendPublicContactRequest(managerId, walletId, args, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the result the plain form resolves with.
    @objc(sendContactRequestWithWaitResult:walletId:args:resolve:reject:)
    public func sendContactRequestWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendPublicContactRequest(managerId, walletId, args, wantWaitResult: true, resolve, reject)
    }

    /// `sendContactRequest`, or its `...WithWaitResult` form.
    private func sendPublicContactRequest(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                sender: try given.id("senderId"),
                recipient: try given.id("recipientId"),
                intent: try DashSdkDashPayMarshal.contactRequestIntent(given.string("intent"), "args.intent"),
                label: try given.optionalString("accountLabel"),
                proof: try given.optionalBytes("autoAcceptProof"),
                choice: try DashSdkDashPayMarshal.shieldedAddressChoice(
                    given.optionalString("shieldedAddress"), "args.shieldedAddress"))
        }) else { return }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
            defer { withExtendedLifetime(signer) {} }
            if !wantWaitResult {
                let outcome = try await wallet.sendContactRequest(
                    senderIdentityId: input.sender,
                    recipientIdentityId: input.recipient,
                    intent: input.intent,
                    shieldedAddress: input.choice,
                    accountLabel: input.label,
                    autoAcceptProof: input.proof,
                    signer: signer)
                return DashSdkDashPayMarshal.contactRequestResult(outcome)
            }
            let written = try await wallet.sendContactRequestWithWaitResult(
                senderIdentityId: input.sender,
                recipientIdentityId: input.recipient,
                intent: input.intent,
                shieldedAddress: input.choice,
                accountLabel: input.label,
                autoAcceptProof: input.proof,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkDashPayMarshal.contactRequestResult(written.value), evidence: written.evidence)
        }
    }

    @objc(sendPrivateContactRequest:walletId:args:resolve:reject:)
    public func sendPrivateContactRequest(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendPrivateRequest(managerId, walletId, args, wantWaitResult: false, resolve, reject)
    }

    /// Resolves with `{ value, evidence }`: `value` is the result the plain form resolves with.
    @objc(sendPrivateContactRequestWithWaitResult:walletId:args:resolve:reject:)
    public func sendPrivateContactRequestWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        sendPrivateRequest(managerId, walletId, args, wantWaitResult: true, resolve, reject)
    }

    /// `sendPrivateContactRequest`, or its `...WithWaitResult` form.
    private func sendPrivateRequest(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?, wantWaitResult: Bool,
        _ resolve: @escaping DashSdkResolve, _ reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try given.number("account"),
                sender: try given.id("senderId"),
                recipient: try given.id("recipientId"),
                intent: try DashSdkDashPayMarshal.contactRequestIntent(given.string("intent"), "args.intent"),
                label: try given.optionalString("accountLabel"),
                proof: try given.optionalBytes("autoAcceptProof"),
                choice: try DashSdkDashPayMarshal.shieldedAddressChoice(
                    given.optionalString("shieldedAddress"), "args.shieldedAddress"))
        }) else { return }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            let signer = KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
            defer { withExtendedLifetime(signer) {} }
            if !wantWaitResult {
                let outcome = try await entry.manager.sendPrivateContactRequest(
                    walletId: input.wallet,
                    resolver: MnemonicResolver(),
                    account: input.account,
                    senderIdentityId: input.sender,
                    recipientIdentityId: input.recipient,
                    intent: input.intent,
                    shieldedAddress: input.choice,
                    accountLabel: input.label,
                    autoAcceptProof: input.proof,
                    signer: signer)
                return DashSdkDashPayMarshal.contactRequestResult(outcome)
            }
            let written = try await entry.manager.sendPrivateContactRequestWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                senderIdentityId: input.sender,
                recipientIdentityId: input.recipient,
                intent: input.intent,
                shieldedAddress: input.choice,
                accountLabel: input.label,
                autoAcceptProof: input.proof,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkDashPayMarshal.contactRequestResult(written.value), evidence: written.evidence)
        }
    }

    @objc(syncContactRequests:walletId:resolve:reject:)
    public func syncContactRequests(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            _ = try await wallet.syncContactRequests()
            return nil
        }
    }

    @objc(syncPrivateContactRequests:walletId:maxPages:resolve:reject:)
    public func syncPrivateContactRequests(
        _ managerId: Any?, walletId: Any?, maxPages: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet,
                    maxPages: try DashSdkArguments.optionalNumber(maxPages, "maxPages"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            let result: PrivateContactSyncResult
            if let pages = input.maxPages {
                result = try await wallet.syncPrivateContactRequests(maxPages: pages)
            } else {
                result = try await wallet.syncPrivateContactRequests()
            }
            return DashSdkMarshal.privateSyncReport(result)
        }
    }

    @objc(contactLists:walletId:identityId:resolve:reject:)
    public func contactLists(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            let identity = try wallet.managedIdentity(identityId: input.identity)
            return [
                "incoming": DashSdkMarshal.hexList(try identity.getIncomingContactRequestIds()),
                "outgoing": DashSdkMarshal.hexList(try identity.getSentContactRequestIds()),
                "established": DashSdkMarshal.hexList(try identity.getEstablishedContactIds()),
            ]
        }
    }

    @objc(acceptContactRequest:walletId:ourIdentityId:senderIdentityId:account:shieldedAddress:resolve:reject:)
    public func acceptContactRequest(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, senderIdentityId: Any?, account: Any?,
        shieldedAddress: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                ours: try DashSdkCalls.id(ourIdentityId, "ourIdentityId"),
                sender: try DashSdkCalls.id(senderIdentityId, "senderIdentityId"),
                account: try DashSdkArguments.number(account, "account"),
                choice: try DashSdkDashPayMarshal.shieldedAddressChoice(
                    DashSdkArguments.optionalString(shieldedAddress, "shieldedAddress"), "shieldedAddress"))
        }) else { return }
        run(resolve, reject) { registry in
            let entry = try registry.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            guard let request = try wallet.managedIdentity(identityId: input.ours)
                .getIncomingContactRequest(senderId: input.sender)
            else {
                throw DashSdkBridgeError(
                    "the wallet holds no incoming contact request from senderIdentityId to ourIdentityId")
            }
            let signer = KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
            defer { withExtendedLifetime(signer) {} }
            let accepted = try await entry.manager.acceptContactRequestReplyingInKind(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                request: request,
                shieldedAddress: input.choice,
                signer: signer)
            return DashSdkDashPayMarshal.acceptedContactRequest(accepted)
        }
    }

    @objc(privateContact:walletId:ourIdentityId:contactIdentityId:resolve:reject:)
    public func privateContact(
        _ managerId: Any?, walletId: Any?, ourIdentityId: Any?, contactIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                ours: try DashSdkCalls.id(ourIdentityId, "ourIdentityId"),
                contact: try DashSdkCalls.id(contactIdentityId, "contactIdentityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            let info = try wallet.managedIdentity(identityId: input.ours).privateContact(contactId: input.contact)
            return DashSdkMarshal.orNull(info.map(DashSdkMarshal.privateContact))
        }
    }

    @objc(reserveContactPaymentAddress:walletId:fromIdentityId:toContactIdentityId:resolve:reject:)
    public func reserveContactPaymentAddress(
        _ managerId: Any?, walletId: Any?, fromIdentityId: Any?, toContactIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                from: try DashSdkCalls.id(fromIdentityId, "fromIdentityId"),
                to: try DashSdkCalls.id(toContactIdentityId, "toContactIdentityId"))
        }) else { return }
        run(resolve, reject) { registry in
            let wallet = try DashSdkCalls.wallet(try registry.entry(input.manager), input.wallet)
            return try await wallet.reserveDashPayPaymentAddress(fromIdentityId: input.from, toContactIdentityId: input.to)
        }
    }
}
