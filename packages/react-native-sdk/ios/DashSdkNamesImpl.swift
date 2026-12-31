import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkNames` (the DPNS names
/// area), for its Objective-C++ class only (`ios/DashSdkNames.mm`); hosts
/// call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkNames.ts` first, then makes one SDK call on the main
/// actor and converts the result (`DashSdkNamesMarshal`). Signing calls use
/// the manager's `KeychainSigner`, as the first module's do.
@objc(DashSdkNamesImpl)
public final class DashSdkNamesImpl: NSObject, Sendable {
    @objc public override init() {
        super.init()
    }

    /// The module is going away. It starts nothing per manager and holds
    /// nothing per instance.
    @objc public func invalidate() {}

    /// A manager id alone.
    private static func manager(_ managerId: Any?) throws -> String {
        try DashSdkArguments.string(managerId, "managerId")
    }

    /// The manager's signer for a wallet write that signs. Rust holds an
    /// unretained pointer to it for the whole SDK call, so every call site
    /// binds it to a name and ends with `defer { withExtendedLifetime(signer) {} }`,
    /// which keeps it until the awaited call has returned.
    @MainActor
    private static func signer(_ entry: DashSdkManagerEntry) -> KeychainSigner {
        KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
    }

    // MARK: - Background DPNS sync

    @objc(startDpnsSync:resolve:reject:)
    public func startDpnsSync(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // No interval: the SDK's own, as on Android.
            try DashSdkCalls.entry(manager).manager.startDpnsSync()
            return nil
        }
    }

    @objc(stopDpnsSync:resolve:reject:)
    public func stopDpnsSync(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(manager).manager.stopDpnsSync()
            return nil
        }
    }

    @objc(isDpnsSyncRunning:resolve:reject:)
    public func isDpnsSyncRunning(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(manager).manager.isDpnsSyncRunning()
        }
    }

    @objc(isDpnsSyncing:resolve:reject:)
    public func isDpnsSyncing(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(manager).manager.isDpnsSyncing()
        }
    }

    @objc(setDpnsSyncInterval:seconds:resolve:reject:)
    public func setDpnsSyncInterval(
        _ managerId: Any?, seconds: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             seconds: try DashSdkArguments.uint64(try DashSdkArguments.string(seconds, "seconds"), "seconds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(input.manager).manager.setDpnsSyncInterval(seconds: input.seconds)
            return nil
        }
    }

    @objc(dpnsSyncNow:resolve:reject:)
    public func dpnsSyncNow(_ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let summary = try await DashSdkCalls.entry(manager).manager.dpnsSyncNow()
            return DashSdkNamesMarshal.syncSummary(summary)
        }
    }

    @objc(dpnsLastSyncUnixSeconds:resolve:reject:)
    public func dpnsLastSyncUnixSeconds(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = DashSdkCalls.read(reject, { try Self.manager(managerId) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try DashSdkCalls.entry(manager).manager.dpnsLastSyncUnixSeconds())
        }
    }

    // MARK: - Registration

    @objc(dpnsCheckAvailability:name:resolve:reject:)
    public func dpnsCheckAvailability(
        _ managerId: Any?, name: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), name: try DashSdkNamesMarshal.text(name, "name"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let available = try await DashSdkCalls.entry(input.manager).sdk.dpnsCheckAvailability(name: input.name)
            return DashSdkNamesMarshal.availability(available)
        }
    }

    @objc(dpnsContestFundToJoin:name:resolve:reject:)
    public func dpnsContestFundToJoin(
        _ managerId: Any?, name: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), name: try DashSdkNamesMarshal.text(name, "name"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let fund = try await DashSdkCalls.entry(input.manager).sdk.dpnsContestFundToJoin(name: input.name)
            return DashSdkMarshal.orNull(fund.map(DashSdkMarshal.decimal))
        }
    }

    /// The arguments of `registerDpnsName` and its `...WithWaitResult` sibling.
    private static func registerInput(
        _ managerId: Any?, _ walletId: Any?, _ identityId: Any?, _ name: Any?, _ maxContestFund: Any?
    ) throws -> (manager: String, wallet: Data, identity: Data, name: String, maxContestFund: UInt64?) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (
            manager: ids.manager, wallet: ids.wallet,
            identity: try DashSdkCalls.id(identityId, "identityId"),
            name: try DashSdkNamesMarshal.text(name, "name"),
            maxContestFund: try DashSdkArguments.optionalString(maxContestFund, "maxContestFund")
                .map { try DashSdkNamesMarshal.maxContestFund(try DashSdkArguments.uint64($0, "maxContestFund")) })
    }

    @objc(registerDpnsName:walletId:identityId:name:maxContestFund:resolve:reject:)
    public func registerDpnsName(
        _ managerId: Any?, walletId: Any?, identityId: Any?, name: Any?, maxContestFund: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.registerInput(managerId, walletId, identityId, name, maxContestFund)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            return try await wallet.registerDpnsName(
                identityId: input.identity,
                name: input.name,
                signer: signer,
                maxContestFund: input.maxContestFund)
        }
    }

    /// Resolves with the full name and the evidence of the registration's
    /// waits, up to three steps in the order they were sent.
    @objc(registerDpnsNameWithWaitResult:walletId:identityId:name:maxContestFund:resolve:reject:)
    public func registerDpnsNameWithWaitResult(
        _ managerId: Any?, walletId: Any?, identityId: Any?, name: Any?, maxContestFund: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.registerInput(managerId, walletId, identityId, name, maxContestFund)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.registerDpnsNameWithWaitResult(
                identityId: input.identity,
                name: input.name,
                signer: signer,
                maxContestFund: input.maxContestFund)
            return DashSdkBatchMarshal.walletWriteResult(value: written.value, evidence: written.evidence)
        }
    }

    // MARK: - An identity's names

    /// The identity's `PersistentDPNSName` rows the SDK's own predicate
    /// selects (the names it still owns on the manager's network), read
    /// from the manager's SwiftData container through the model's public
    /// members, in the order the store gives them.
    @objc(identityDpnsNames:identityId:resolve:reject:)
    public func identityDpnsNames(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let context = ModelContext(entry.modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentDPNSName>(
                predicate: PersistentDPNSName.predicate(identityId: input.identity, network: entry.network)))
            return rows.map(DashSdkNamesMarshal.storedName)
        }
    }

    @objc(syncDpnsNames:walletId:identityId:resolve:reject:)
    public func syncDpnsNames(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try await wallet.syncDpnsNames(identityId: input.identity)
        }
    }

    /// The sync, then the read of what it stored: the pair SwiftExampleApp
    /// makes, and the one Kotlin call `contestedDpnsNames` makes.
    @objc(contestedDpnsNames:walletId:identityId:resolve:reject:)
    public func contestedDpnsNames(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let refreshed = try await wallet.syncContestedDpnsNames(identityId: input.identity)
            let labels = try wallet.managedIdentity(identityId: input.identity).getContestedDpnsNames()
            return DashSdkNamesMarshal.contested(labels: labels, refreshedCount: refreshed)
        }
    }

    // MARK: - Giving a name up

    @objc(dpnsNameGiveUpChoices:walletId:ownerIdentityId:name:resolve:reject:)
    public func dpnsNameGiveUpChoices(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, name: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
                name: try DashSdkNamesMarshal.text(name, "name"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let choices = try await wallet.dpnsNameGiveUpChoices(ownerIdentityId: input.owner, name: input.name)
            return DashSdkNamesMarshal.giveUpChoices(choices)
        }
    }

    /// The arguments of `giveUpDpnsName` and its `...WithWaitResult` sibling.
    private static func giveUpInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (manager: String, wallet: Data, owner: Data, name: String, document: Data, method: DpnsNameGiveUpMethod)
    {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try given.id("ownerIdentityId"),
            name: try DashSdkNamesMarshal.noNul(try given.string("name"), "args.name"),
            document: try given.id("expectedDocumentId"),
            method: try DashSdkNamesMarshal.giveUpMethod(try given.string("method"), "args.method"))
    }

    @objc(giveUpDpnsName:walletId:args:resolve:reject:)
    public func giveUpDpnsName(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.giveUpInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let result = try await wallet.giveUpDpnsName(
                ownerIdentityId: input.owner,
                name: input.name,
                expectedDocumentId: input.document,
                method: input.method,
                signer: signer)
            return DashSdkNamesMarshal.givenUp(result)
        }
    }

    @objc(giveUpDpnsNameWithWaitResult:walletId:args:resolve:reject:)
    public func giveUpDpnsNameWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.giveUpInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.giveUpDpnsNameWithWaitResult(
                ownerIdentityId: input.owner,
                name: input.name,
                expectedDocumentId: input.document,
                method: input.method,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkNamesMarshal.givenUp(written.value), evidence: written.evidence)
        }
    }

    /// `ManagedPlatformWallet.giveUpClearsMainName(mainName:givenUpName:)`:
    /// whether giving up `givenUpName` clears the main-name pick `mainName`
    /// (`null` for none), by Rust's rule. The call needs no wallet; the
    /// manager id must still name an open manager, as on Android.
    @objc(dpnsGiveUpClearsMainName:mainName:givenUpName:resolve:reject:)
    public func dpnsGiveUpClearsMainName(
        _ managerId: Any?, mainName: Any?, givenUpName: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             mainName: try DashSdkArguments.optionalString(mainName, "mainName"),
             givenUpName: try DashSdkArguments.string(givenUpName, "givenUpName"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            _ = try DashSdkCalls.entry(input.manager)
            return try ManagedPlatformWallet.giveUpClearsMainName(
                mainName: input.mainName, givenUpName: input.givenUpName)
        }
    }

    // MARK: - Marketplace

    @objc(myDpnsMarketplaceNames:walletId:identityId:resolve:reject:)
    public func myDpnsMarketplaceNames(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                identity: try DashSdkArguments.optionalString(identityId, "identityId")
                    .map { try DashSdkArguments.id($0, "identityId") })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try await wallet.myDpnsMarketplaceNames(identityId: input.identity)
                .map(DashSdkNamesMarshal.nameState)
        }
    }

    @objc(searchDpnsMarketplace:walletId:prefix:limit:startAfter:resolve:reject:)
    public func searchDpnsMarketplace(
        _ managerId: Any?, walletId: Any?, prefix: Any?, limit: Any?, startAfter: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                prefix: try DashSdkNamesMarshal.text(prefix, "prefix"),
                limit: try DashSdkArguments.optionalNumber(limit, "limit"),
                startAfter: try DashSdkArguments.optionalString(startAfter, "startAfter")
                    .map { try DashSdkArguments.id($0, "startAfter") })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            // Only what the host passed is passed: an omitted limit keeps the
            // SDK's default.
            let names: [DpnsMarketplaceName]
            if let limit = input.limit {
                names = try await wallet.searchDpnsMarketplace(
                    prefix: input.prefix, limit: limit, startAfter: input.startAfter)
            } else {
                names = try await wallet.searchDpnsMarketplace(prefix: input.prefix, startAfter: input.startAfter)
            }
            return names.map(DashSdkNamesMarshal.marketplaceName)
        }
    }

    @objc(dpnsMarketplaceNameState:walletId:name:resolve:reject:)
    public func dpnsMarketplaceNameState(
        _ managerId: Any?, walletId: Any?, name: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, name: try DashSdkNamesMarshal.text(name, "name"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            let state = try await wallet.dpnsMarketplaceNameState(name: input.name)
            return DashSdkMarshal.orNull(state.map(DashSdkNamesMarshal.marketplaceName))
        }
    }

    @objc(dpnsNameHistory:walletId:name:resolve:reject:)
    public func dpnsNameHistory(
        _ managerId: Any?, walletId: Any?, name: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, name: try DashSdkNamesMarshal.text(name, "name"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try await wallet.dpnsNameHistory(name: input.name).map(DashSdkNamesMarshal.historyEvent)
        }
    }

    /// The arguments of `setDpnsNamePrice` and its `...WithWaitResult` sibling.
    private static func setPriceInput(
        _ managerId: Any?, _ walletId: Any?, _ ownerIdentityId: Any?, _ name: Any?, _ priceCredits: Any?
    ) throws -> (manager: String, wallet: Data, owner: Data, name: String, price: UInt64) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
            name: try DashSdkNamesMarshal.text(name, "name"),
            price: try DashSdkArguments.uint64(
                try DashSdkArguments.string(priceCredits, "priceCredits"), "priceCredits"))
    }

    @objc(setDpnsNamePrice:walletId:ownerIdentityId:name:priceCredits:resolve:reject:)
    public func setDpnsNamePrice(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, name: Any?, priceCredits: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.setPriceInput(managerId, walletId, ownerIdentityId, name, priceCredits)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let state = try await wallet.setDpnsNamePrice(
                ownerIdentityId: input.owner, name: input.name, priceCredits: input.price,
                signer: signer)
            return DashSdkNamesMarshal.marketplaceName(state)
        }
    }

    @objc(setDpnsNamePriceWithWaitResult:walletId:ownerIdentityId:name:priceCredits:resolve:reject:)
    public func setDpnsNamePriceWithWaitResult(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, name: Any?, priceCredits: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.setPriceInput(managerId, walletId, ownerIdentityId, name, priceCredits)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.setDpnsNamePriceWithWaitResult(
                ownerIdentityId: input.owner, name: input.name, priceCredits: input.price,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkNamesMarshal.marketplaceName(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `delistDpnsName` and its `...WithWaitResult` sibling.
    private static func delistInput(_ managerId: Any?, _ walletId: Any?, _ ownerIdentityId: Any?, _ name: Any?)
        throws -> (manager: String, wallet: Data, owner: Data, name: String)
    {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
            name: try DashSdkNamesMarshal.text(name, "name"))
    }

    @objc(delistDpnsName:walletId:ownerIdentityId:name:resolve:reject:)
    public func delistDpnsName(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, name: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.delistInput(managerId, walletId, ownerIdentityId, name)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let state = try await wallet.delistDpnsName(
                ownerIdentityId: input.owner, name: input.name, signer: signer)
            return DashSdkNamesMarshal.marketplaceName(state)
        }
    }

    @objc(delistDpnsNameWithWaitResult:walletId:ownerIdentityId:name:resolve:reject:)
    public func delistDpnsNameWithWaitResult(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, name: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.delistInput(managerId, walletId, ownerIdentityId, name)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.delistDpnsNameWithWaitResult(
                ownerIdentityId: input.owner, name: input.name, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkNamesMarshal.marketplaceName(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `transferDpnsName` and its `...WithWaitResult` sibling.
    private static func transferInput(
        _ managerId: Any?, _ walletId: Any?, _ ownerIdentityId: Any?, _ name: Any?, _ recipientIdentityId: Any?
    ) throws -> (manager: String, wallet: Data, owner: Data, name: String, recipient: Data) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (
            manager: ids.manager, wallet: ids.wallet,
            owner: try DashSdkCalls.id(ownerIdentityId, "ownerIdentityId"),
            name: try DashSdkNamesMarshal.text(name, "name"),
            recipient: try DashSdkCalls.id(recipientIdentityId, "recipientIdentityId"))
    }

    @objc(transferDpnsName:walletId:ownerIdentityId:name:recipientIdentityId:resolve:reject:)
    public func transferDpnsName(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, name: Any?, recipientIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.transferInput(managerId, walletId, ownerIdentityId, name, recipientIdentityId)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let state = try await wallet.transferDpnsName(
                ownerIdentityId: input.owner, name: input.name, recipientId: input.recipient,
                signer: signer)
            return DashSdkNamesMarshal.marketplaceName(state)
        }
    }

    @objc(transferDpnsNameWithWaitResult:walletId:ownerIdentityId:name:recipientIdentityId:resolve:reject:)
    public func transferDpnsNameWithWaitResult(
        _ managerId: Any?, walletId: Any?, ownerIdentityId: Any?, name: Any?, recipientIdentityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.transferInput(managerId, walletId, ownerIdentityId, name, recipientIdentityId)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.transferDpnsNameWithWaitResult(
                ownerIdentityId: input.owner, name: input.name, recipientId: input.recipient,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkNamesMarshal.marketplaceName(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `purchaseDpnsName` and its `...WithWaitResult` sibling.
    private static func purchaseInput(
        _ managerId: Any?, _ walletId: Any?, _ purchaserIdentityId: Any?, _ name: Any?, _ expectedPriceCredits: Any?
    ) throws -> (manager: String, wallet: Data, purchaser: Data, name: String, price: UInt64) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        return (
            manager: ids.manager, wallet: ids.wallet,
            purchaser: try DashSdkCalls.id(purchaserIdentityId, "purchaserIdentityId"),
            name: try DashSdkNamesMarshal.text(name, "name"),
            price: try DashSdkArguments.uint64(
                try DashSdkArguments.string(expectedPriceCredits, "expectedPriceCredits"),
                "expectedPriceCredits"))
    }

    @objc(purchaseDpnsName:walletId:purchaserIdentityId:name:expectedPriceCredits:resolve:reject:)
    public func purchaseDpnsName(
        _ managerId: Any?, walletId: Any?, purchaserIdentityId: Any?, name: Any?, expectedPriceCredits: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.purchaseInput(managerId, walletId, purchaserIdentityId, name, expectedPriceCredits)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let state = try await wallet.purchaseDpnsName(
                purchaserIdentityId: input.purchaser, name: input.name, expectedPriceCredits: input.price,
                signer: signer)
            return DashSdkNamesMarshal.marketplaceName(state)
        }
    }

    @objc(purchaseDpnsNameWithWaitResult:walletId:purchaserIdentityId:name:expectedPriceCredits:resolve:reject:)
    public func purchaseDpnsNameWithWaitResult(
        _ managerId: Any?, walletId: Any?, purchaserIdentityId: Any?, name: Any?, expectedPriceCredits: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.purchaseInput(managerId, walletId, purchaserIdentityId, name, expectedPriceCredits)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let wallet = try DashSdkCalls.wallet(entry, input.wallet)
            let signer = Self.signer(entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.purchaseDpnsNameWithWaitResult(
                purchaserIdentityId: input.purchaser, name: input.name, expectedPriceCredits: input.price,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkNamesMarshal.marketplaceName(written.value), evidence: written.evidence)
        }
    }

    @objc(syncDpnsMarketplace:walletId:resolve:reject:)
    public func syncDpnsMarketplace(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return DashSdkNamesMarshal.marketplaceSyncSummary(try await wallet.syncDpnsMarketplace())
        }
    }

    // MARK: - Queries

    @objc(dpnsGetUsernames:identityId:limit:resolve:reject:)
    public func dpnsGetUsernames(
        _ managerId: Any?, identityId: Any?, limit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             identity: try DashSdkNamesMarshal.text(identityId, "identityId"),
             limit: try DashSdkArguments.optionalNumber(limit, "limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // `nil` is the Swift SDK's own default, as an omitted limit is.
            let rows = try await DashSdkCalls.entry(input.manager).sdk.dpnsGetUsername(
                identityId: input.identity, limit: input.limit)
            return try DashSdkNamesMarshal.usernames(rows, "result")
        }
    }

    @objc(dpnsResolve:name:resolve:reject:)
    public func dpnsResolve(
        _ managerId: Any?, name: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId), name: try DashSdkNamesMarshal.text(name, "name"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let hex = try await DashSdkCalls.entry(input.manager).sdk.dpnsResolve(name: input.name)
            // The Swift SDK gives the id in hex; the query calls of this
            // module give ids in base58, as the Kotlin SDK's does.
            guard let id = Data(hexString: hex) else {
                throw DashSdkBridgeError("the SDK's dpnsResolve result is not hex")
            }
            return id.toBase58String()
        }
    }

    @objc(dpnsSearch:prefix:limit:resolve:reject:)
    public func dpnsSearch(
        _ managerId: Any?, prefix: Any?, limit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             prefix: try DashSdkNamesMarshal.text(prefix, "prefix"),
             limit: try DashSdkArguments.optionalNumber(limit, "limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let rows = try await DashSdkCalls.entry(input.manager).sdk.dpnsSearch(
                prefix: input.prefix, limit: input.limit)
            return try DashSdkNamesMarshal.usernames(rows, "result")
        }
    }

    @objc(dpnsGetAllContestedUsernames:limit:startAfter:resolve:reject:)
    public func dpnsGetAllContestedUsernames(
        _ managerId: Any?, limit: Any?, startAfter: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             limit: try DashSdkArguments.number(limit, "limit"),
             startAfter: try DashSdkNamesMarshal.optionalText(startAfter, "startAfter"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).sdk.dpnsGetAllContestedUsernames(
                limit: input.limit, startAfter: input.startAfter)
        }
    }

    @objc(dpnsGetContestedVoteState:name:limit:resolve:reject:)
    public func dpnsGetContestedVoteState(
        _ managerId: Any?, name: Any?, limit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             name: try DashSdkNamesMarshal.text(name, "name"),
             limit: try DashSdkArguments.optionalNumber(limit, "limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            // Only what the host passed is passed: an omitted limit keeps the
            // SDK's default.
            let state: [String: Any]
            if let limit = input.limit {
                state = try await sdk.dpnsGetContestedVoteState(name: input.name, limit: limit)
            } else {
                state = try await sdk.dpnsGetContestedVoteState(name: input.name)
            }
            return try DashSdkNamesMarshal.contestedVoteState(state)
        }
    }

    @objc(dpnsGetContestedVotersForIdentity:name:contestantId:limit:resolve:reject:)
    public func dpnsGetContestedVotersForIdentity(
        _ managerId: Any?, name: Any?, contestantId: Any?, limit: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try Self.manager(managerId),
             name: try DashSdkNamesMarshal.text(name, "name"),
             contestant: try DashSdkNamesMarshal.text(contestantId, "contestantId"),
             limit: try DashSdkArguments.optionalNumber(limit, "limit"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let sdk = try DashSdkCalls.entry(input.manager).sdk
            let rows: [[String: Any]]
            if let limit = input.limit {
                rows = try await sdk.dpnsGetContestedVotersForIdentity(
                    name: input.name, contestantId: input.contestant, limit: limit)
            } else {
                rows = try await sdk.dpnsGetContestedVotersForIdentity(
                    name: input.name, contestantId: input.contestant)
            }
            return try DashSdkNamesMarshal.voters(rows)
        }
    }
}
