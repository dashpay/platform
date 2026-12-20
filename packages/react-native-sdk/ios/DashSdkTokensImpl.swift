import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkTokens` (the tokens
/// area), for its Objective-C++ class only (`ios/DashSdkTokens.mm`); hosts
/// call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkTokens.ts` first (`DashSdkTokensArgs`,
/// `DashSdkTokensMarshal`), then makes one SDK call on the main actor and
/// converts the result. Token actions sign with the manager's
/// `KeychainSigner(modelContainer:network:)`, as the `DashSdk` calls do.
@objc(DashSdkTokensImpl)
public final class DashSdkTokensImpl: NSObject, Sendable {
    @objc public override init() {
        super.init()
    }

    /// The module is going away. This module holds nothing per instance and
    /// starts nothing per manager that outlives a call.
    @objc public func invalidate() {}

    // MARK: - Argument helpers

    private static func manager(_ managerId: Any?) throws -> String {
        try DashSdkArguments.string(managerId, "managerId")
    }

    private static func identity(_ identityId: Any?, _ name: String = "identityId") throws -> Data {
        try DashSdkCalls.id(identityId, name)
    }

    /// The manager and wallet ids and the `args` object of a wallet call.
    /// Only the ids and the values read from `args` reach the SDK call:
    /// the object itself stays in `DashSdkCalls.read`.
    private static func walletCall(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?
    ) throws -> (ids: (manager: String, wallet: Data), args: DashSdkTokensArgs) {
        (ids: try DashSdkCalls.managerAndWallet(managerId, walletId), args: try DashSdkTokensArgs.of(args, "args"))
    }

    /// The fields every token action has.
    private struct Target {
        let identityId: Data
        let contractId: Data
        let tokenPosition: UInt16

        init(_ args: DashSdkTokensArgs) throws {
            identityId = try args.id("identityId")
            contractId = try args.id("contractId")
            tokenPosition = try args.uint16("tokenPosition")
        }
    }

    @MainActor
    private static func signer(_ entry: DashSdkManagerEntry) -> KeychainSigner {
        KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
    }

    // MARK: - Identity token sync

    @objc(startIdentityTokenSync:resolve:reject:)
    public func startIdentityTokenSync(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(manager).manager.startIdentityTokenSync()
            return nil
        }
    }

    @objc(stopIdentityTokenSync:resolve:reject:)
    public func stopIdentityTokenSync(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(manager).manager.stopIdentityTokenSync()
            return nil
        }
    }

    @objc(isIdentityTokenSyncRunning:resolve:reject:)
    public func isIdentityTokenSyncRunning(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(manager).manager.isIdentityTokenSyncRunning()
        }
    }

    @objc(isIdentityTokenSyncing:resolve:reject:)
    public func isIdentityTokenSyncing(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(manager).manager.isIdentityTokenSyncing()
        }
    }

    @objc(setIdentityTokenSyncInterval:seconds:resolve:reject:)
    public func setIdentityTokenSyncInterval(
        _ managerId: Any?, seconds: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             seconds: try DashSdkArguments.uint64(try DashSdkArguments.string(seconds, "seconds"), "seconds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(input.manager).manager.setIdentityTokenSyncInterval(seconds: input.seconds)
            return nil
        }
    }

    @objc(lastIdentityTokenSyncUnixSeconds:identityId:resolve:reject:)
    public func lastIdentityTokenSyncUnixSeconds(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identity: try Self.identity(identityId))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkTokensMarshal.decimal(
                try DashSdkCalls.entry(input.manager).manager.lastIdentityTokenSyncUnixSeconds(for: input.identity))
        }
    }

    @objc(syncIdentityTokensNow:resolve:reject:)
    public func syncIdentityTokensNow(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(manager).manager.syncIdentityTokensNow()
            return nil
        }
    }

    @objc(registerIdentityForTokenSync:identityId:tokenIds:resolve:reject:)
    public func registerIdentityForTokenSync(
        _ managerId: Any?, identityId: Any?, tokenIds: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             identity: try Self.identity(identityId),
             tokens: try DashSdkTokensArgs.idList(tokenIds, "tokenIds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(input.manager).manager.registerIdentityForTokenSync(
                identityId: input.identity, tokenIds: input.tokens)
            return nil
        }
    }

    @objc(unregisterIdentityForTokenSync:identityId:resolve:reject:)
    public func unregisterIdentityForTokenSync(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identity: try Self.identity(identityId))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(input.manager).manager.unregisterIdentityForTokenSync(identityId: input.identity)
            return nil
        }
    }

    @objc(updateWatchedTokensForTokenSync:identityId:tokenIds:resolve:reject:)
    public func updateWatchedTokensForTokenSync(
        _ managerId: Any?, identityId: Any?, tokenIds: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             identity: try Self.identity(identityId),
             tokens: try DashSdkTokensArgs.idList(tokenIds, "tokenIds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(input.manager).manager.updateWatchedTokensForTokenSync(
                identityId: input.identity, tokenIds: input.tokens)
            return nil
        }
    }

    @objc(identityTokenSyncState:identityId:resolve:reject:)
    public func identityTokenSyncState(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identity: try Self.identity(identityId))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let snapshot = try DashSdkCalls.entry(input.manager).manager.identityTokenSyncState(for: input.identity)
            return DashSdkTokensMarshal.orNull(snapshot.map(DashSdkTokensMarshal.syncSnapshot))
        }
    }

    @objc(allIdentityTokenSyncRows:resolve:reject:)
    public func allIdentityTokenSyncRows(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(manager).manager.allIdentityTokenSyncRows().map(DashSdkTokensMarshal.syncRow)
        }
    }

    // MARK: - Stored rows

    /// The `PersistentToken` rows whose contract is on the manager's network,
    /// as SwiftExampleApp's token list selects them, in the store's order.
    @objc(storedTokens:resolve:reject:)
    public func storedTokens(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(manager)
            let network = entry.network.rawValue
            let context = ModelContext(entry.modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentToken>(
                predicate: #Predicate { $0.dataContract?.networkRaw == network }))
            return rows.map(DashSdkTokensMarshal.storedToken)
        }
    }

    /// The `PersistentTokenBalance` rows of the identity on the manager's network.
    @objc(storedTokenBalances:identityId:resolve:reject:)
    public func storedTokenBalances(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identity: try Self.identity(identityId))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let network = entry.network.rawValue
            let identity = input.identity
            let context = ModelContext(entry.modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentTokenBalance>(
                predicate: #Predicate { $0.identityId == identity && $0.networkRaw == network }))
            return rows.map(DashSdkTokensMarshal.storedBalance)
        }
    }

    /// The `PersistentTokenHistoryEvent` rows of the token row `tokenRowId`
    /// whose contract is on the manager's network, the network `storedTokens`
    /// selects by: history rows carry no network of their own and the Swift
    /// SDK's stored history is not scoped to one, so another network's token
    /// row gives no rows.
    @objc(storedTokenHistoryEvents:tokenRowId:resolve:reject:)
    public func storedTokenHistoryEvents(
        _ managerId: Any?, tokenRowId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             row: try DashSdkArguments.bytes(try DashSdkArguments.string(tokenRowId, "tokenRowId"), "tokenRowId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let key = input.row
            let network = entry.network.rawValue
            let context = ModelContext(entry.modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentTokenHistoryEvent>(
                predicate: #Predicate { $0.token?.id == key && $0.token?.dataContract?.networkRaw == network }))
            return rows.map(DashSdkTokensMarshal.storedHistoryEvent)
        }
    }

    // MARK: - Token ids

    @objc(calculateTokenId:contractId:position:resolve:reject:)
    public func calculateTokenId(
        _ managerId: Any?, contractId: Any?, position: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             contract: try DashSdkCalls.id(contractId, "contractId"),
             position: try DashSdkTokensMarshal.uint16(try DashSdkArguments.number(position, "position"), "position"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let text = try DashSdkCalls.entry(input.manager).sdk.calculateTokenId(
                contractId: DashSdkTokensMarshal.base58(input.contract), position: input.position)
            return try DashSdkTokensMarshal.hexOfBase58(text, "the token id")
        }
    }

    // MARK: - Token actions

    @objc(tokenTransfer:walletId:args:resolve:reject:)
    public func tokenTransfer(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, target: try Target(call),
                    recipient: try call.id("recipientId"), amount: try call.uint64("amount"),
                    note: try call.optionalString("publicNote"), keyId: try call.number("signingKeyId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let balances = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenTransfer(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, recipient: input.recipient, amount: input.amount,
                publicNote: input.note, signingKeyId: input.keyId, signer: Self.signer(entry))
            return DashSdkTokensMarshal.balances(balances)
        }
    }

    @objc(tokenMint:walletId:args:resolve:reject:)
    public func tokenMint(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, target: try Target(call),
                    recipient: try call.optionalId("recipientId"), amount: try call.uint64("amount"),
                    note: try call.optionalString("publicNote"),
                    group: try DashSdkTokensMarshal.optionalGroupAction(call),
                    keyId: try call.number("signingKeyId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let balances = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenMint(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, recipient: input.recipient, amount: input.amount,
                publicNote: input.note, groupAction: input.group, signingKeyId: input.keyId,
                signer: Self.signer(entry))
            return DashSdkTokensMarshal.balances(balances)
        }
    }

    @objc(tokenBurn:walletId:args:resolve:reject:)
    public func tokenBurn(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, target: try Target(call), amount: try call.uint64("amount"),
                    note: try call.optionalString("publicNote"),
                    group: try DashSdkTokensMarshal.optionalGroupAction(call),
                    keyId: try call.number("signingKeyId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let balances = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenBurn(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, amount: input.amount, publicNote: input.note,
                groupAction: input.group, signingKeyId: input.keyId, signer: Self.signer(entry))
            return DashSdkTokensMarshal.balances(balances)
        }
    }

    /// The arguments of freeze, unfreeze and destroy frozen funds.
    private static func frozenIdentityCall(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?
    ) throws -> (ids: (manager: String, wallet: Data), target: Target, frozen: Data,
                 note: String?, group: GroupActionMode, keyId: UInt32) {
        let (ids, call) = try walletCall(managerId, walletId, args)
        return (ids: ids, target: try Target(call), frozen: try call.id("frozenIdentityId"),
                note: try call.optionalString("publicNote"),
                group: try DashSdkTokensMarshal.optionalGroupAction(call),
                keyId: try call.number("signingKeyId"))
    }

    @objc(tokenFreeze:walletId:args:resolve:reject:)
    public func tokenFreeze(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.frozenIdentityCall(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenFreeze(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, frozenIdentityId: input.frozen, publicNote: input.note,
                groupAction: input.group, signingKeyId: input.keyId, signer: Self.signer(entry))
            return nil
        }
    }

    @objc(tokenUnfreeze:walletId:args:resolve:reject:)
    public func tokenUnfreeze(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.frozenIdentityCall(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenUnfreeze(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, frozenIdentityId: input.frozen, publicNote: input.note,
                groupAction: input.group, signingKeyId: input.keyId, signer: Self.signer(entry))
            return nil
        }
    }

    @objc(tokenDestroyFrozenFunds:walletId:args:resolve:reject:)
    public func tokenDestroyFrozenFunds(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.frozenIdentityCall(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenDestroyFrozenFunds(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, frozenIdentityId: input.frozen, publicNote: input.note,
                groupAction: input.group, signingKeyId: input.keyId, signer: Self.signer(entry))
            return nil
        }
    }

    /// The arguments of pause and resume.
    private static func emergencyCall(
        _ managerId: Any?, _ walletId: Any?, _ args: Any?
    ) throws -> (ids: (manager: String, wallet: Data), target: Target, note: String?,
                 group: GroupActionMode, keyId: UInt32) {
        let (ids, call) = try walletCall(managerId, walletId, args)
        return (ids: ids, target: try Target(call), note: try call.optionalString("publicNote"),
                group: try DashSdkTokensMarshal.optionalGroupAction(call),
                keyId: try call.number("signingKeyId"))
    }

    @objc(tokenPause:walletId:args:resolve:reject:)
    public func tokenPause(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.emergencyCall(managerId, walletId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenPause(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, publicNote: input.note, groupAction: input.group,
                signingKeyId: input.keyId, signer: Self.signer(entry))
            return nil
        }
    }

    @objc(tokenResume:walletId:args:resolve:reject:)
    public func tokenResume(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.emergencyCall(managerId, walletId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenResume(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, publicNote: input.note, groupAction: input.group,
                signingKeyId: input.keyId, signer: Self.signer(entry))
            return nil
        }
    }

    @objc(tokenClaim:walletId:args:resolve:reject:)
    public func tokenClaim(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, target: try Target(call),
                    distribution: try DashSdkTokensMarshal.distributionType(
                        try call.string("distributionType"), "args.distributionType"),
                    note: try call.optionalString("publicNote"), keyId: try call.number("signingKeyId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenClaim(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, distributionType: input.distribution,
                publicNote: input.note, signingKeyId: input.keyId, signer: Self.signer(entry))
            return nil
        }
    }

    @objc(tokenSetPrice:walletId:args:resolve:reject:)
    public func tokenSetPrice(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, target: try Target(call), price: try call.uint64("pricePerToken"),
                    note: try call.optionalString("publicNote"),
                    group: try DashSdkTokensMarshal.optionalGroupAction(call),
                    keyId: try call.number("signingKeyId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenSetPrice(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, pricePerToken: input.price, publicNote: input.note,
                groupAction: input.group, signingKeyId: input.keyId, signer: Self.signer(entry))
            return nil
        }
    }

    @objc(tokenSetPriceTiers:walletId:args:resolve:reject:)
    public func tokenSetPriceTiers(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, target: try Target(call),
                    tiers: try call.objects("tiers").map(DashSdkTokensMarshal.priceTier),
                    note: try call.optionalString("publicNote"),
                    group: try DashSdkTokensMarshal.optionalGroupAction(call))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenSetPriceTiers(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, tiers: input.tiers, publicNote: input.note,
                groupAction: input.group, signer: Self.signer(entry))
            return nil
        }
    }

    @objc(tokenPurchase:walletId:args:resolve:reject:)
    public func tokenPurchase(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, target: try Target(call), amount: try call.uint64("amount"),
                    cost: try call.uint64("expectedTotalCost"), keyId: try call.number("signingKeyId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenPurchase(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, amount: input.amount, expectedTotalCost: input.cost,
                signingKeyId: input.keyId, signer: Self.signer(entry))
            return nil
        }
    }

    /// `signingKeyId` is read for its type and not used: the Swift call
    /// takes none (Rust picks the key).
    @objc(tokenUpdateConfig:walletId:args:resolve:reject:)
    public func tokenUpdateConfig(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            _ = try call.number("signingKeyId")
            return (ids: ids, target: try Target(call),
                    change: try DashSdkTokensMarshal.configChange(try call.object("change")),
                    note: try call.optionalString("publicNote"),
                    group: try DashSdkTokensMarshal.optionalGroupAction(call))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let outcome = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenUpdateConfig(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, change: input.change, publicNote: input.note,
                groupAction: input.group, signer: Self.signer(entry))
            return DashSdkTokensMarshal.configOutcome(outcome)
        }
    }

    @objc(tokenCoSignConfigUpdate:walletId:args:resolve:reject:)
    public func tokenCoSignConfigUpdate(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            let proposed = try call.object("proposedChange")
            return (ids: ids, target: try Target(call),
                    change: TokenProposedConfigChange(
                        ffiTag: try proposed.uint8("ffiTag"), payloadJSON: try proposed.string("payloadJson")),
                    note: try call.optionalString("publicNote"),
                    groupPosition: try call.uint16("groupPosition"),
                    actionId: try call.id("actionId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let outcome = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenUpdateConfig(
                identityId: input.target.identityId, contractId: input.target.contractId,
                tokenPosition: input.target.tokenPosition, proposedChange: input.change, publicNote: input.note,
                groupPosition: input.groupPosition, actionId: input.actionId, signer: Self.signer(entry))
            return DashSdkTokensMarshal.configOutcome(outcome)
        }
    }

    /// `SDK.persistProvenTokenBalances`, into the manager's main context, as
    /// SwiftExampleApp passes its main `ModelContext`.
    @objc(persistProvenTokenBalances:args:resolve:reject:)
    public func persistProvenTokenBalances(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkTokensArgs.of(args, "args")
            return (manager: try Self.manager(managerId),
                    contract: try given.id("contractId"),
                    position: try given.uint16("tokenPosition"),
                    row: try given.bytes("tokenRowId"),
                    balances: try DashSdkTokensMarshal.balancesInput(given, "balances"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            try entry.sdk.persistProvenTokenBalances(
                contractId: input.contract, tokenPosition: input.position, tokenRelationshipKey: input.row,
                balances: input.balances, in: entry.modelContainer.mainContext)
            return nil
        }
    }

    // MARK: - Group actions

    @objc(tokenPendingGroupActions:walletId:args:resolve:reject:)
    public func tokenPendingGroupActions(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, contract: try call.id("contractId"),
                    position: try call.uint16("groupContractPosition"),
                    status: try DashSdkTokensMarshal.walletGroupStatusRaw(try call.string("status"), "args.status"),
                    start: try call.optionalId("startAtActionId"),
                    limit: try call.optionalUInt16("limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            // An omitted limit is the Swift SDK's own default for it, 0.
            let actions = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenPendingGroupActions(
                contractId: input.contract, groupContractPosition: input.position,
                status: try DashSdkTokensMarshal.walletGroupStatus(input.status),
                startAtActionId: input.start, limit: input.limit ?? 0)
            return actions.map(DashSdkTokensMarshal.groupAction)
        }
    }

    @objc(tokenGroupActionSigners:walletId:args:resolve:reject:)
    public func tokenGroupActionSigners(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, contract: try call.id("contractId"),
                    position: try call.uint16("groupContractPosition"),
                    status: try DashSdkTokensMarshal.walletGroupStatusRaw(try call.string("status"), "args.status"),
                    action: try call.id("actionId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let signers = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenGroupActionSigners(
                contractId: input.contract, groupContractPosition: input.position,
                status: try DashSdkTokensMarshal.walletGroupStatus(input.status), actionId: input.action)
            return signers.map(DashSdkTokensMarshal.groupActionSigner)
        }
    }

    // MARK: - Token history

    /// The paging fields of a history read. An omitted limit is the Swift
    /// SDK's own default for it, 0.
    private static func paging(_ args: DashSdkTokensArgs) throws -> (startAfter: Data?, limit: UInt32) {
        (startAfter: try args.optionalId("startAfter"), limit: try args.optionalNumber("limit") ?? 0)
    }

    @objc(tokenHistory:walletId:args:resolve:reject:)
    public func tokenHistory(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, token: try call.id("tokenId"),
                    kind: try DashSdkTokensMarshal.namedCase(
                        try call.string("kind"), "args.kind", of: TokenHistoryKind.self),
                    paging: try Self.paging(call))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let page = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenHistory(
                tokenId: input.token, kind: input.kind, startAfter: input.paging.startAfter, limit: input.paging.limit)
            return DashSdkTokensMarshal.historyPage(page)
        }
    }

    @objc(tokenHistoryByIdentity:walletId:args:resolve:reject:)
    public func tokenHistoryByIdentity(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, token: try call.id("tokenId"),
                    kind: try DashSdkTokensMarshal.namedCase(
                        try call.string("kind"), "args.kind", of: TokenHistoryKind.self),
                    role: try DashSdkTokensMarshal.namedCase(
                        try call.string("role"), "args.role", of: TokenHistoryRole.self),
                    identity: try call.id("identityId"),
                    paging: try Self.paging(call))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let page = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenHistory(
                tokenId: input.token, kind: input.kind, role: input.role, identityId: input.identity,
                startAfter: input.paging.startAfter, limit: input.paging.limit)
            return DashSdkTokensMarshal.historyPage(page)
        }
    }

    @objc(tokenEmergencyActionHistory:walletId:args:resolve:reject:)
    public func tokenEmergencyActionHistory(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, token: try call.id("tokenId"),
                    action: try DashSdkTokensMarshal.namedCase(
                        try call.string("action"), "args.action", of: TokenHistoryEmergencyAction.self),
                    paging: try Self.paging(call))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let page = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenEmergencyActionHistory(
                tokenId: input.token, action: input.action, startAfter: input.paging.startAfter,
                limit: input.paging.limit)
            return DashSdkTokensMarshal.historyPage(page)
        }
    }

    @objc(tokenConfigUpdateHistory:walletId:args:resolve:reject:)
    public func tokenConfigUpdateHistory(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, token: try call.id("tokenId"), item: try call.uint8("changeItemType"),
                    paging: try Self.paging(call))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let page = try await DashSdkCalls.wallet(entry, input.ids.wallet).tokenConfigUpdateHistory(
                tokenId: input.token, changeItemType: input.item, startAfter: input.paging.startAfter,
                limit: input.paging.limit)
            return DashSdkTokensMarshal.historyPage(page)
        }
    }

    @objc(tokenHistoryKindIndexes:resolve:reject:)
    public func tokenHistoryKindIndexes(_ kind: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let historyKind = DashSdkCalls.read(reject, {
            try DashSdkTokensMarshal.namedCase(
                try DashSdkArguments.string(kind, "kind"), "kind", of: TokenHistoryKind.self)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            [
                "byDate": try historyKind.isIndexedByDate(),
                "byActor": try historyKind.isIndexed(byIdentityAs: .actor),
                "bySubject": try historyKind.isIndexed(byIdentityAs: .subject),
            ] as [String: Any]
        }
    }

    // MARK: - Token and group queries

    @objc(getIdentityTokenBalances:identityId:tokenIds:resolve:reject:)
    public func getIdentityTokenBalances(
        _ managerId: Any?, identityId: Any?, tokenIds: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identity: try Self.identity(identityId),
             tokens: try DashSdkTokensArgs.idList(tokenIds, "tokenIds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let balances = try await DashSdkCalls.entry(input.manager).sdk.getIdentityTokenBalances(
                identityId: DashSdkTokensMarshal.base58(input.identity),
                tokenIds: input.tokens.map(DashSdkTokensMarshal.base58))
            return try DashSdkTokensMarshal.jsonText(balances)
        }
    }

    @objc(getIdentitiesTokenBalances:identityIds:tokenId:resolve:reject:)
    public func getIdentitiesTokenBalances(
        _ managerId: Any?, identityIds: Any?, tokenId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identities: try DashSdkTokensArgs.idList(identityIds, "identityIds"),
             token: try DashSdkCalls.id(tokenId, "tokenId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let balances = try await DashSdkCalls.entry(input.manager).sdk.getIdentitiesTokenBalances(
                identityIds: input.identities.map(DashSdkTokensMarshal.base58),
                tokenId: DashSdkTokensMarshal.base58(input.token))
            return try DashSdkTokensMarshal.jsonText(balances)
        }
    }

    /// `SDK.getIdentityTokenInfos(identityId:tokenIds:limit:offset:)`, its
    /// JSON text unchanged. Platform's query takes no page, so the Swift SDK
    /// refuses `args.limit` or `args.offset` given (`SDKError.invalidParameter`),
    /// as Android refuses them.
    @objc(getIdentityTokenInfos:args:resolve:reject:)
    public func getIdentityTokenInfos(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkTokensArgs.of(args, "args")
            return (manager: try Self.manager(managerId), identity: try given.id("identityId"),
                    tokens: try given.optionalIdList("tokenIds"), limit: try given.optionalNumber("limit"),
                    offset: try given.optionalNumber("offset"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let infos = try await DashSdkCalls.entry(input.manager).sdk.getIdentityTokenInfos(
                identityId: DashSdkTokensMarshal.base58(input.identity),
                tokenIds: input.tokens?.map(DashSdkTokensMarshal.base58), limit: input.limit, offset: input.offset)
            return try DashSdkTokensMarshal.jsonText(infos)
        }
    }

    @objc(getIdentitiesTokenInfos:identityIds:tokenId:resolve:reject:)
    public func getIdentitiesTokenInfos(
        _ managerId: Any?, identityIds: Any?, tokenId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identities: try DashSdkTokensArgs.idList(identityIds, "identityIds"),
             token: try DashSdkCalls.id(tokenId, "tokenId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let infos = try await DashSdkCalls.entry(input.manager).sdk.getIdentitiesTokenInfos(
                identityIds: input.identities.map(DashSdkTokensMarshal.base58),
                tokenId: DashSdkTokensMarshal.base58(input.token))
            return try DashSdkTokensMarshal.jsonText(infos)
        }
    }

    @objc(getTokenStatuses:tokenIds:resolve:reject:)
    public func getTokenStatuses(
        _ managerId: Any?, tokenIds: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), tokens: try DashSdkTokensArgs.idList(tokenIds, "tokenIds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let statuses = try await DashSdkCalls.entry(input.manager).sdk.getTokenStatuses(
                tokenIds: input.tokens.map(DashSdkTokensMarshal.base58))
            return try DashSdkTokensMarshal.jsonText(statuses)
        }
    }

    @objc(getTokenDirectPurchasePrices:tokenIds:resolve:reject:)
    public func getTokenDirectPurchasePrices(
        _ managerId: Any?, tokenIds: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), tokens: try DashSdkTokensArgs.idList(tokenIds, "tokenIds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let prices = try await DashSdkCalls.entry(input.manager).sdk.getTokenDirectPurchasePrices(
                tokenIds: input.tokens.map(DashSdkTokensMarshal.base58))
            return try DashSdkTokensMarshal.jsonText(prices)
        }
    }

    @objc(getTokenPerpetualDistributionLastClaim:identityId:tokenId:resolve:reject:)
    public func getTokenPerpetualDistributionLastClaim(
        _ managerId: Any?, identityId: Any?, tokenId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identity: try Self.identity(identityId),
             token: try DashSdkCalls.id(tokenId, "tokenId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let claim = try await DashSdkCalls.entry(input.manager).sdk.getTokenPerpetualDistributionLastClaim(
                identityId: DashSdkTokensMarshal.base58(input.identity), tokenId: DashSdkTokensMarshal.base58(input.token))
            return try DashSdkTokensMarshal.jsonText(claim)
        }
    }

    @objc(getTokenTotalSupply:tokenId:resolve:reject:)
    public func getTokenTotalSupply(
        _ managerId: Any?, tokenId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), token: try DashSdkCalls.id(tokenId, "tokenId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkTokensMarshal.decimal(try await DashSdkCalls.entry(input.manager).sdk.getTokenTotalSupply(
                tokenId: DashSdkTokensMarshal.base58(input.token)))
        }
    }

    /// Omitted paging fields are the Swift SDK's own defaults for them
    /// (0, no recipient, `true`, 0), the same as the Kotlin SDK's.
    @objc(getTokenPreProgrammedDistributions:args:resolve:reject:)
    public func getTokenPreProgrammedDistributions(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkTokensArgs.of(args, "args")
            return (manager: try Self.manager(managerId), token: try given.id("tokenId"),
                    startTimeMs: try given.optionalUInt64("startTimeMs") ?? 0,
                    startRecipient: try given.optionalId("startRecipient"),
                    included: try given.optionalBool("startRecipientIncluded") ?? true,
                    limit: try given.optionalNumber("limit") ?? 0)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let distributions = try await DashSdkCalls.entry(input.manager).sdk.getTokenPreProgrammedDistributions(
                tokenId: DashSdkTokensMarshal.base58(input.token), startTimeMs: input.startTimeMs,
                startRecipient: input.startRecipient.map(DashSdkTokensMarshal.base58),
                startRecipientIncluded: input.included, limit: input.limit)
            return try DashSdkTokensMarshal.jsonText(distributions)
        }
    }

    // Group positions and the group action page size are read as `UInt16`:
    // the Swift SDK takes them as `UInt32` and narrows them with a trapping
    // `UInt16(...)`, so a larger number would end the app instead of
    // rejecting.

    @objc(getGroupInfo:contractId:groupContractPosition:resolve:reject:)
    public func getGroupInfo(
        _ managerId: Any?, contractId: Any?, groupContractPosition: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), contract: try DashSdkCalls.id(contractId, "contractId"),
             position: try DashSdkTokensMarshal.uint16(
                try DashSdkArguments.number(groupContractPosition, "groupContractPosition"), "groupContractPosition"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let info = try await DashSdkCalls.entry(input.manager).sdk.getGroupInfo(
                contractId: DashSdkTokensMarshal.base58(input.contract),
                groupContractPosition: UInt32(input.position))
            return try DashSdkTokensMarshal.jsonText(info)
        }
    }

    /// `startGroupContractPositionIncluded` must be `true`: the Swift SDK
    /// takes it and does not pass it on (`dash_sdk_group_get_infos` has no
    /// such parameter).
    @objc(getGroupInfos:args:resolve:reject:)
    public func getGroupInfos(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkTokensArgs.of(args, "args")
            let values = (manager: try Self.manager(managerId), contract: try given.id("contractId"),
                          start: try given.optionalUInt16("startAtGroupContractPosition"),
                          count: try given.optionalNumber("count"))
            try given.startAlwaysIncluded(
                "startGroupContractPositionIncluded", call: "getGroupInfos",
                sdkGap: "paging that leaves the start group out (getGroupInfos drops startGroupContractPositionIncluded)")
            return values
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let infos = try await DashSdkCalls.entry(input.manager).sdk.getGroupInfos(
                contractId: DashSdkTokensMarshal.base58(input.contract),
                startAtGroupContractPosition: input.start.map { UInt32($0) },
                startGroupContractPositionIncluded: true, count: input.count)
            return try DashSdkTokensMarshal.jsonText(infos)
        }
    }

    /// `startActionIdIncluded` must be `true`: the Swift SDK takes it and
    /// does not pass it on, and `dash_sdk_group_get_actions` always includes
    /// the start action.
    @objc(getGroupActions:args:resolve:reject:)
    public func getGroupActions(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkTokensArgs.of(args, "args")
            let values = (manager: try Self.manager(managerId), contract: try given.id("contractId"),
                          position: try given.uint16("groupContractPosition"),
                          status: try DashSdkTokensMarshal.queryGroupStatus(try given.string("status"), "args.status"),
                          start: try given.optionalId("startActionId"),
                          count: try given.optionalUInt16("count"))
            try given.startAlwaysIncluded(
                "startActionIdIncluded", call: "getGroupActions",
                sdkGap: "paging that leaves the start action out (getGroupActions always includes startActionId)")
            return values
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let actions = try await DashSdkCalls.entry(input.manager).sdk.getGroupActions(
                contractId: DashSdkTokensMarshal.base58(input.contract),
                groupContractPosition: UInt32(input.position),
                status: input.status, startActionId: input.start.map(DashSdkTokensMarshal.base58),
                startActionIdIncluded: true, count: input.count.map { UInt32($0) })
            return try DashSdkTokensMarshal.jsonText(actions)
        }
    }

    @objc(getGroupActionSigners:args:resolve:reject:)
    public func getGroupActionSigners(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkTokensArgs.of(args, "args")
            return (manager: try Self.manager(managerId), contract: try given.id("contractId"),
                    position: try given.uint16("groupContractPosition"),
                    status: try DashSdkTokensMarshal.queryGroupStatus(try given.string("status"), "args.status"),
                    action: try given.id("actionId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let signers = try await DashSdkCalls.entry(input.manager).sdk.getGroupActionSigners(
                contractId: DashSdkTokensMarshal.base58(input.contract),
                groupContractPosition: UInt32(input.position),
                status: input.status, actionId: DashSdkTokensMarshal.base58(input.action))
            return try DashSdkTokensMarshal.jsonText(signers)
        }
    }

    @objc(getContractGroupInfo:contractGroupId:resolve:reject:)
    public func getContractGroupInfo(
        _ managerId: Any?, contractGroupId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), group: try DashSdkCalls.id(contractGroupId, "contractGroupId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let info = try await DashSdkCalls.entry(input.manager).sdk.getContractGroupInfo(
                contractGroupId: DashSdkTokensMarshal.base58(input.group))
            return try DashSdkTokensMarshal.contractGroupInfo(info)
        }
    }

    // MARK: - Batch transactions

    /// `ManagedPlatformWallet.executeBatch(_:identityId:userFeeIncrease:signer:)`.
    /// A failure is the SDK's `BatchError`, whose signed batch and
    /// `mayStillExecute` the rejection carries (`DashSdkErrors`).
    @objc(executeBatch:walletId:args:resolve:reject:)
    public func executeBatch(
        _ managerId: Any?, walletId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (ids, call) = try Self.walletCall(managerId, walletId, args)
            return (ids: ids, identity: try call.id("identityId"), items: try DashSdkBatchMarshal.items(call),
                    feeIncrease: try call.optionalUInt16("userFeeIncrease"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.ids.wallet)
            // An omitted fee increase leaves the Swift SDK's own default.
            let result: BatchResult
            if let feeIncrease = input.feeIncrease {
                result = try await wallet.executeBatch(
                    input.items, identityId: input.identity, userFeeIncrease: feeIncrease,
                    signer: Self.signer(entry))
            } else {
                result = try await wallet.executeBatch(
                    input.items, identityId: input.identity, signer: Self.signer(entry))
            }
            return DashSdkBatchMarshal.result(result)
        }
    }

    /// `ManagedPlatformWallet.listPendingBatches(identityId:)`.
    @objc(listPendingBatches:walletId:identityId:resolve:reject:)
    public func listPendingBatches(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId), identity: try Self.identity(identityId))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let records = try await DashSdkCalls.wallet(entry, input.ids.wallet)
                .listPendingBatches(identityId: input.identity)
            return records.map(DashSdkBatchMarshal.intent)
        }
    }

    /// `ManagedPlatformWallet.resolvePendingBatch(identityId:intentId:)`.
    @objc(resolvePendingBatch:walletId:identityId:intentId:resolve:reject:)
    public func resolvePendingBatch(
        _ managerId: Any?, walletId: Any?, identityId: Any?, intentId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId), identity: try Self.identity(identityId),
             intent: try DashSdkCalls.id(intentId, "intentId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.ids.manager)
            let record = try await DashSdkCalls.wallet(entry, input.ids.wallet)
                .resolvePendingBatch(identityId: input.identity, intentId: input.intent)
            return DashSdkBatchMarshal.intent(record)
        }
    }
}
