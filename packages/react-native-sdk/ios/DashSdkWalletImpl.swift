import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkWallet` (the wallet
/// area), for its Objective-C++ class only (`ios/DashSdkWallet.mm`); hosts
/// call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkWallet.ts` first, then makes one SDK call on the main
/// actor. A call on a manager finds it with `DashSdkCalls.entry`, whichever
/// `DashSdk` instance opened it.
///
/// The stored-row reads (`storedWallets`, `walletAccounts`, ...) fetch the
/// SDK's SwiftData models from the manager entry's `modelContainer` in a new
/// `ModelContext` and copy them out; nothing is ever written to that store.
/// Results are converted by `DashSdkWalletMarshal`. The pod compiles the
/// Swift SDK into this same module, so the SDK's internal members are
/// visible here; only its public API is read, as a host would.
@objc(DashSdkWalletImpl)
public final class DashSdkWalletImpl: NSObject, Sendable {
    @objc public override init() {
        super.init()
    }

    /// The module is going away. This module holds nothing yet; a call that
    /// starts something per manager cancels it in the manager entry's
    /// `onClose` hook, and anything held per module instance is released
    /// here.
    @objc public func invalidate() {}

    // MARK: - Mnemonics

    @objc(generateMnemonic:resolve:reject:)
    public func generateMnemonic(_ wordCount: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let count = DashSdkCalls.read(reject, { try DashSdkArguments.number(wordCount, "wordCount") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try Mnemonic.generate(wordCount: count)
        }
    }

    @objc(validateMnemonic:resolve:reject:)
    public func validateMnemonic(_ phrase: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let text = DashSdkCalls.read(reject, { try DashSdkArguments.string(phrase, "phrase") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            Mnemonic.validate(text)
        }
    }

    // MARK: - Secure storage

    @objc(walletMnemonic:walletId:resolve:reject:)
    public func walletMnemonic(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            // The Keychain is process-wide; the manager id is still checked,
            // as on Android, where the storage belongs to the manager.
            _ = try DashSdkCalls.entry(input.manager)
            return try WalletStorage().retrieveMnemonic(for: input.wallet)
        }
    }

    @objc(walletIdsWithMnemonic:resolve:reject:)
    public func walletIdsWithMnemonic(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            _ = try DashSdkCalls.entry(manager)
            return DashSdkMarshal.hexList(try WalletStorage().listWalletIdsWithMnemonic())
        }
    }

    @objc(deleteWalletMnemonic:walletId:resolve:reject:)
    public func deleteWalletMnemonic(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            _ = try DashSdkCalls.entry(input.manager)
            try WalletStorage().deleteMnemonic(for: input.wallet)
            return nil
        }
    }

    @objc(walletKeychainMetadata:walletId:resolve:reject:)
    public func walletKeychainMetadata(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            _ = try DashSdkCalls.entry(input.manager)
            let metadata = try WalletStorage().metadata(for: input.wallet)
            return DashSdkMarshal.orNull(metadata.map(DashSdkWalletMarshal.keychainMetadata))
        }
    }

    @objc(setWalletKeychainMetadata:walletId:metadata:resolve:reject:)
    public func setWalletKeychainMetadata(
        _ managerId: Any?, walletId: Any?, metadata: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(metadata, "metadata")
            return (
                manager: ids.manager, wallet: ids.wallet,
                name: try given.optionalString("name"),
                description: try given.optionalString("description"),
                networks: try DashSdkWalletMarshal.optionalStrings(metadata, "metadata", "networks"),
                birthHeight: try given.optionalNumber("birthHeight"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            _ = try DashSdkCalls.entry(input.manager)
            let metadata = WalletKeychainMetadata(
                name: input.name, walletDescription: input.description,
                networks: input.networks, birthHeight: input.birthHeight)
            try WalletStorage().setMetadata(metadata, for: input.wallet)
            return nil
        }
    }

    @objc(deleteWalletKeychainMetadata:walletId:resolve:reject:)
    public func deleteWalletKeychainMetadata(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            _ = try DashSdkCalls.entry(input.manager)
            try WalletStorage().deleteMetadata(for: input.wallet)
            return nil
        }
    }

    // MARK: - Stored rows

    @objc(storedWallets:resolve:reject:)
    public func storedWallets(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let context = ModelContext(try DashSdkCalls.entry(manager).modelContainer)
            return try context.fetch(FetchDescriptor<PersistentWallet>()).map(DashSdkWalletMarshal.storedWallet)
        }
    }

    @objc(walletAccounts:walletId:resolve:reject:)
    public func walletAccounts(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            return try Self.accounts(input.wallet, in: context).map(DashSdkWalletMarshal.storedAccount)
        }
    }

    @objc(walletCoreAddresses:walletId:resolve:reject:)
    public func walletCoreAddresses(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            return try Self.accounts(input.wallet, in: context).flatMap { account in
                account.coreAddresses.map { DashSdkWalletMarshal.storedCoreAddress($0, account: account) }
            }
        }
    }

    @objc(walletTxos:walletId:resolve:reject:)
    public func walletTxos(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let walletBytes = input.wallet
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentTxo>(
                predicate: #Predicate { $0.walletId == walletBytes }))
            return try rows.map(DashSdkWalletMarshal.storedTxo)
        }
    }

    /// Wallet `walletId`'s view (`WalletTransaction`) of the stored
    /// transaction of each display-order txid: the `PersistentTransaction`
    /// row of each txid, reversed to the wire order the rows are keyed by,
    /// projected by `WalletTransaction.history(for:from:)`. That projection
    /// leaves out a row the wallet has no part in and gives each txid once,
    /// in its own order; a txid without a row is left out too.
    @objc(storedTransactions:walletId:txids:resolve:reject:)
    public func storedTransactions(
        _ managerId: Any?, walletId: Any?, txids: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                txids: try DashSdkWalletMarshal.txidList(txids, "txids"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try input.txids.flatMap { txid -> [PersistentTransaction] in
                try context.fetch(FetchDescriptor<PersistentTransaction>(
                    predicate: #Predicate { $0.txid == txid }))
            }
            return WalletTransaction.history(for: input.wallet, from: rows)
                .map(DashSdkWalletMarshal.storedTransaction)
        }
    }

    @objc(walletIdentityKeys:walletId:resolve:reject:)
    public func walletIdentityKeys(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let walletBytes = input.wallet
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let identities = try context.fetch(FetchDescriptor<PersistentIdentity>(
                predicate: #Predicate { $0.wallet?.walletId == walletBytes }))
            return identities.flatMap { identity in
                identity.publicKeys.map { DashSdkWalletMarshal.storedIdentityKey($0, identity: identity) }
            }
        }
    }

    /// The wallet's `PersistentAccount` rows, in the order the store gives them.
    @MainActor
    private static func accounts(_ walletId: Data, in context: ModelContext) throws -> [PersistentAccount] {
        try context.fetch(FetchDescriptor<PersistentAccount>(
            predicate: #Predicate { $0.wallet.walletId == walletId }))
    }

    // MARK: - Balances and unlock

    @objc(accountBalances:walletId:resolve:reject:)
    public func accountBalances(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(input.manager).manager.accountBalances(for: input.wallet)
                .map(DashSdkWalletMarshal.accountBalance)
        }
    }

    @objc(walletBalance:walletId:resolve:reject:)
    public func walletBalance(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkWalletMarshal.walletBalance(try wallet.balance())
        }
    }

    @objc(unlockWallet:walletId:resolve:reject:)
    public func unlockWallet(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            return try entry.manager.unlockWalletFromKeychain(wallet)
        }
    }

    @objc(walletUnlockStatus:walletId:resolve:reject:)
    public func walletUnlockStatus(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let status = try DashSdkCalls.entry(input.manager).manager.dashPayUnlockStatus[input.wallet]
            return DashSdkMarshal.orNull(status.map(DashSdkWalletMarshal.unlockStatus))
        }
    }

    // MARK: - Keys

    @objc(accountExtendedPublicKey:resolve:reject:)
    public func accountExtendedPublicKey(
        _ extendedPublicKeyBytes: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let bytes = DashSdkCalls.read(reject, {
            try DashSdkArguments.bytes(
                try DashSdkArguments.string(extendedPublicKeyBytes, "extendedPublicKeyBytes"), "extendedPublicKeyBytes")
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.orNull(PlatformWalletManager.accountExtendedPubKeyString(bytes: bytes))
        }
    }

    @objc(providerKey:walletId:args:resolve:reject:)
    public func providerKey(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                kind: try DashSdkWalletMarshal.providerKeyKind(try given.string("kind"), "args.kind"),
                index: try given.number("index"),
                includePrivate: try DashSdkWalletMarshal.bool(args, "args", "includePrivate"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let key = try wallet.providerKeyAtIndex(
                kind: input.kind, index: input.index, includePrivate: input.includePrivate)
            return DashSdkWalletMarshal.providerKey(key)
        }
    }

    @objc(coreAddressPrivateKey:walletId:address:resolve:reject:)
    public func coreAddressPrivateKey(
        _ managerId: Any?, walletId: Any?, address: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, address: try DashSdkArguments.string(address, "address"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let key = try wallet.coreAddressPrivateKey(address: input.address)
            return ["hex": key.hex, "wif": key.wif]
        }
    }

    // MARK: - Core payments

    @objc(sendCoreTransaction:walletId:args:resolve:reject:)
    public func sendCoreTransaction(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                recipients: try DashSdkWalletMarshal.recipients(args, "args"),
                // Checked here; converted again in the body, as the SDK's
                // enum is not `Sendable`.
                accountType: try given.optionalString("accountType").map { tag -> String in
                    _ = try DashSdkWalletMarshal.coreAccountType(tag, "args.accountType")
                    return tag
                },
                accountIndex: try given.optionalNumber("accountIndex"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let network = entry.network
            // Signing reads the Keychain and the broadcast blocks until the
            // network answers (up to the SPV client's acceptance wait), all
            // in synchronous FFI calls: they run off the main actor so the
            // host's UI keeps running. The task holds the wallet until it
            // ends; only the outcome comes back to the main actor.
            let outcome = try await Task.detached(priority: .userInitiated) {
                let accountType = try input.accountType.map {
                    try DashSdkWalletMarshal.coreAccountType($0, "args.accountType")
                }
                let builder = try CoreTransactionBuilder(network: network)
                for recipient in input.recipients {
                    _ = try builder.addOutput(address: recipient.address, amountDuffs: recipient.amount)
                }
                // Only what the host passed is passed: an omitted option
                // keeps the Swift SDK's default.
                let transaction: FinalizedCoreTransaction
                switch (accountType, input.accountIndex) {
                case let (type?, index?):
                    transaction = try builder.finalizeAtomic(wallet: wallet, accountType: type, accountIndex: index)
                case let (type?, nil):
                    transaction = try builder.finalizeAtomic(wallet: wallet, accountType: type)
                case let (nil, index?):
                    transaction = try builder.finalizeAtomic(wallet: wallet, accountIndex: index)
                case (nil, nil):
                    transaction = try builder.finalizeAtomic(wallet: wallet)
                }
                return try wallet.coreWallet().broadcastTransactionWithOutcome(transaction)
            }.value
            return DashSdkWalletMarshal.sendOutcome(outcome)
        }
    }

    @objc(validateCoreAddress:network:resolve:reject:)
    public func validateCoreAddress(
        _ address: Any?, network: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (address: try DashSdkArguments.string(address, "address"),
             network: try DashSdkMarshal.network(try DashSdkArguments.string(network, "network"), "network"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            Address.validate(input.address, network: input.network)
        }
    }

    @objc(requestTestnetFaucet:resolve:reject:)
    public func requestTestnetFaucet(
        _ address: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let text = DashSdkCalls.read(reject, { try DashSdkArguments.string(address, "address") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            DashSdkWalletMarshal.faucetOutcome(await TestnetFaucet().requestCoreDash(address: text))
        }
    }

    // MARK: - Pending operations

    @objc(pendingOperations:walletId:resolve:reject:)
    public func pendingOperations(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            return try entry.manager.pendingOperations(walletId: input.wallet)
                .map(DashSdkWalletMarshal.pendingOperation)
        }
    }

    @objc(pendingOperationStoreStatus:resolve:reject:)
    public func pendingOperationStoreStatus(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(manager)
            return DashSdkWalletMarshal.pendingOperationStoreStatus(try entry.manager.pendingOperationStoreStatus())
        }
    }

    @objc(abandonPendingOperation:walletId:args:resolve:reject:)
    public func abandonPendingOperation(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkWalletMarshal.abandonPendingOperation(args)
            return (
                manager: ids.manager, wallet: ids.wallet,
                operation: given.operationId, acknowledged: given.acknowledged)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            try entry.manager.abandonPendingOperation(
                walletId: input.wallet, operationId: input.operation,
                acknowledgingPossibleExecution: input.acknowledged)
            return nil
        }
    }

    // MARK: - Key health

    @objc(deriveIdentityKeyAtSlot:walletId:args:resolve:reject:)
    public func deriveIdentityKeyAtSlot(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                identityIndex: try given.number("identityIndex"),
                keyId: try given.number("keyId"),
                keyType: try given.optionalNumber("keyType").map {
                    try DashSdkWalletMarshal.keyType($0, "args.keyType")
                },
                expected: try given.optionalBytes("expectedPublicKeyData"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let key: ManagedPlatformWallet.DerivedIdentityKey
            if let type = input.keyType {
                key = try wallet.deriveIdentityAuthKeyAtSlot(
                    identityIndex: input.identityIndex, keyId: input.keyId, keyType: type,
                    expectedPublicKeyData: input.expected, network: entry.network)
            } else {
                key = try wallet.deriveIdentityAuthKeyAtSlot(
                    identityIndex: input.identityIndex, keyId: input.keyId,
                    expectedPublicKeyData: input.expected, network: entry.network)
            }
            return DashSdkWalletMarshal.derivedIdentityKey(key)
        }
    }

    @objc(probeIdentityKeyRecoverability:publicKeyData:keyType:resolve:reject:)
    public func probeIdentityKeyRecoverability(
        _ managerId: Any?, publicKeyData: Any?, keyType: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             publicKeyData: try DashSdkArguments.bytes(
                try DashSdkArguments.string(publicKeyData, "publicKeyData"), "publicKeyData"),
             keyType: try DashSdkArguments.optionalNumber(keyType, "keyType").map {
                try DashSdkWalletMarshal.keyType($0, "keyType")
             })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            return try entry.manager.probeIdentityKeyRecoverability(
                publicKeyData: input.publicKeyData, keyType: input.keyType)
        }
    }

    @objc(repairIdentityKey:walletId:identityId:keyId:resolve:reject:)
    public func repairIdentityKey(
        _ managerId: Any?, walletId: Any?, identityId: Any?, keyId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                identityId: try DashSdkCalls.id(identityId, "identityId"),
                keyId: try DashSdkArguments.number(keyId, "keyId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            return try await entry.manager.repairIdentityKey(
                walletId: input.wallet, identityId: input.identityId, keyId: input.keyId)
        }
    }
}
