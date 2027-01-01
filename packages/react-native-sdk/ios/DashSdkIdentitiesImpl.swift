import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkIdentities` (the
/// identities area), for its Objective-C++ class only
/// (`ios/DashSdkIdentities.mm`); hosts call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkIdentities.ts` first (`DashSdkIdentitiesArguments`),
/// then makes its SDK call on the main actor and converts the result
/// (`DashSdkIdentitiesMarshal`). A signing call builds a `KeychainSigner` over
/// the manager's SwiftData container, as the module's other signing calls do.
@objc(DashSdkIdentitiesImpl)
public final class DashSdkIdentitiesImpl: NSObject, Sendable {
    private typealias Arguments = DashSdkIdentitiesArguments
    private typealias Marshal = DashSdkIdentitiesMarshal
    /// The manager id and wallet id most methods start with.
    private typealias Ids = (manager: String, wallet: Data)

    @objc public override init() {
        super.init()
    }

    /// The module is going away. It holds nothing per instance or per manager.
    @objc public func invalidate() {}

    /// The manager's entry and the loaded wallet `ids` names.
    @MainActor
    private static func lookUp(_ ids: (manager: String, wallet: Data)) throws
        -> (entry: DashSdkManagerEntry, wallet: ManagedPlatformWallet)
    {
        let entry = try DashSdkCalls.entry(ids.manager)
        return (entry: entry, wallet: try DashSdkCalls.wallet(entry, ids.wallet))
    }

    /// The manager's signer for a wallet write that signs. Rust holds an
    /// unretained pointer to it for the whole SDK call, so every call site
    /// binds it to a name and ends with `defer { withExtendedLifetime(signer) {} }`,
    /// which keeps it until the awaited call has returned.
    @MainActor
    private static func signer(_ entry: DashSdkManagerEntry) -> KeychainSigner {
        KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
    }

    // MARK: - Registration

    @objc(newIdentityTakesClassicalDashPayKeys:walletId:resolve:reject:)
    public func newIdentityTakesClassicalDashPayKeys(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let ids = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(ids).wallet.newIdentityTakesClassicalDashPayKeys()
        }
    }

    @objc(newIdentityFundingMinimumCredits:walletId:includeDashPayKeys:resolve:reject:)
    public func newIdentityFundingMinimumCredits(
        _ managerId: Any?, walletId: Any?, includeDashPayKeys: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             include: try Arguments.bool(includeDashPayKeys, "includeDashPayKeys"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let credits = try await Self.lookUp(input.ids).wallet.newIdentityFundingMinimumCredits(
                includeDashPayKeys: input.include)
            return DashSdkMarshal.decimal(credits)
        }
    }

    @objc(provisionNewIdentity:walletId:options:resolve:reject:)
    public func provisionNewIdentity(
        _ managerId: Any?, walletId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try Arguments.Object(options, "options")
            return (
                ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
                withPair: try given.bool("withClassicalDashPayKeys"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // The wallet picks and holds the slot; the Swift SDK stores the
            // private keys in the Keychain inside the call.
            let provisioned = try await Self.lookUp(input.ids).wallet.provisionNewIdentity(
                withClassicalDashPayKeys: input.withPair)
            return [
                "identityIndex": provisioned.identityIndex,
                "keys": provisioned.keys.map(Marshal.identityKey),
                "takesClassicalDashPayKeys": provisioned.takesClassicalDashPayKeys,
                "includesClassicalDashPayKeys": provisioned.includesClassicalDashPayKeys,
                "fundingMinimumCredits": DashSdkMarshal.decimal(provisioned.fundingMinimumCredits),
            ] as [String: Any]
        }
    }

    @objc(releaseProvisionedIdentitySlot:walletId:identityIndex:resolve:reject:)
    public func releaseProvisionedIdentitySlot(
        _ managerId: Any?, walletId: Any?, identityIndex: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             index: try DashSdkArguments.number(identityIndex, "identityIndex"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(input.ids).wallet.releaseProvisionedIdentitySlot(input.index)
        }
    }

    @objc(prepareNewIdentityKeys:walletId:identityIndex:resolve:reject:)
    public func prepareNewIdentityKeys(
        _ managerId: Any?, walletId: Any?, identityIndex: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             index: try DashSdkArguments.number(identityIndex, "identityIndex"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let keys = try await Self.lookUp(input.ids).wallet.prePersistIdentityKeysForRegistration(
                identityIndex: input.index)
            return [
                "identityIndex": input.index,
                "keys": keys.keys.map(Marshal.identityKey),
                "takesClassicalDashPayKeys": keys.takesClassicalDashPayKeys,
                // The Swift SDK's key set carries no funding figure.
                "fundingMinimumCredits": NSNull(),
            ] as [String: Any]
        }
    }

    @objc(deriveAndStoreIdentityKey:walletId:args:resolve:reject:)
    public func deriveAndStoreIdentityKey(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try Arguments.Object(args, "args")
            return (
                ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
                identityIndex: try given.read.number("identityIndex"),
                keyId: try given.read.number("keyId"),
                keyType: try Arguments.keyType(try given.read.number("keyType"), "args.keyType"),
                purpose: try Arguments.purpose(try given.read.number("purpose"), "args.purpose"),
                securityLevel: try Arguments.securityLevel(
                    try given.read.number("securityLevel"), "args.securityLevel"),
                identityId: try given.read.optionalId("identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let network = found.entry.network
            let wallet = found.wallet
            // The derivation is synchronous and reads the Keychain through
            // the resolver; the Swift SDK asks for it to run off the main
            // actor.
            let derived = try await Task.detached(priority: .userInitiated) {
                try wallet.deriveIdentityAuthKeyAtSlot(
                    identityIndex: input.identityIndex, keyId: input.keyId, keyType: input.keyType, network: network)
            }.value
            // Back on the main actor, where `PlatformWalletManager.deleteWallet`
            // runs whole (it removes the wallet, then sweeps its Keychain items,
            // with no suspension): store only while the same manager still
            // holds the same wallet, and with no suspension until the write,
            // so a deletion either happened before this check or sweeps the
            // key written here.
            guard let current = try? Self.lookUp(input.ids),
                current.entry === found.entry, current.wallet === wallet
            else {
                throw DashSdkBridgeError(
                    "the wallet was removed or replaced while its key was derived; nothing was stored")
            }
            // The metadata SwiftExampleApp's `IdentityKeyAddition` writes:
            // the identity as hex (empty before registration), the key's
            // data as the signer looks it up, and its hash.
            let metadata = IdentityPrivateKeyMetadata(
                identityId: input.identityId.map(DashSdkMarshal.hex) ?? "",
                keyId: input.keyId,
                walletId: DashSdkMarshal.hex(input.ids.wallet),
                identityIndex: input.identityIndex,
                keyIndex: input.keyId,
                derivationPath: derived.derivationPath,
                publicKey: derived.publicKeyHex,
                publicKeyHash: derived.publicKeyHashHex,
                keyType: input.keyType.rawValue,
                purpose: input.purpose.rawValue,
                securityLevel: input.securityLevel.rawValue)
            guard KeychainManager.shared.storeIdentityPrivateKey(
                derived.privateKeyData, derivationPath: derived.derivationPath, metadata: metadata) != nil
            else {
                throw DashSdkBridgeError("the Keychain did not store the derived key's private key")
            }
            return ["publicKey": DashSdkMarshal.hex(derived.publicKeyData), "derivationPath": derived.derivationPath]
        }
    }

    /// The arguments of `registerIdentityWithFunding` and its
    /// `...WithWaitResult` sibling.
    private static func registerWithFundingInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, amountDuffs: UInt64, accountIndex: UInt32, identityIndex: UInt32,
            keys: [ManagedPlatformWallet.IdentityPubkey])
    {
        let given = try Arguments.Object(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            amountDuffs: try given.read.uint64("amountDuffs"),
            accountIndex: try given.read.number("accountIndex"),
            identityIndex: try given.read.number("identityIndex"),
            keys: try given.identityKeys("keys"))
    }

    @objc(registerIdentityWithFunding:walletId:args:resolve:reject:)
    public func registerIdentityWithFunding(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.registerWithFundingInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let (identityId, _) = try await found.wallet.registerIdentityWithFunding(
                amountDuffs: input.amountDuffs,
                accountIndex: input.accountIndex,
                identityIndex: input.identityIndex,
                identityPubkeys: input.keys,
                signer: signer)
            return DashSdkMarshal.hex(identityId)
        }
    }

    @objc(registerIdentityWithFundingWithWaitResult:walletId:args:resolve:reject:)
    public func registerIdentityWithFundingWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.registerWithFundingInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await found.wallet.registerIdentityWithFundingWithWaitResult(
                amountDuffs: input.amountDuffs,
                accountIndex: input.accountIndex,
                identityIndex: input.identityIndex,
                identityPubkeys: input.keys,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(written.value.0), evidence: written.evidence)
        }
    }

    /// The arguments of `registerIdentityFromAddresses` and its
    /// `...WithWaitResult` sibling.
    private static func registerFromAddressesInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, accountIndex: UInt32, amountCredits: UInt64, identityIndex: UInt32,
            keys: [ManagedPlatformWallet.IdentityPubkey])
    {
        let given = try Arguments.Object(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            accountIndex: try given.read.number("accountIndex"),
            amountCredits: try given.read.uint64("amountCredits"),
            identityIndex: try given.read.number("identityIndex"),
            keys: try given.identityKeys("keys"))
    }

    @objc(registerIdentityFromAddresses:walletId:args:resolve:reject:)
    public func registerIdentityFromAddresses(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.registerFromAddressesInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let created = try await found.wallet.registerIdentityFromAccountAddresses(
                accountIndex: input.accountIndex,
                amountCredits: input.amountCredits,
                identityIndex: input.identityIndex,
                identityPubkeys: input.keys,
                signer: signer)
            return DashSdkMarshal.hex(created.identityId)
        }
    }

    @objc(registerIdentityFromAddressesWithWaitResult:walletId:args:resolve:reject:)
    public func registerIdentityFromAddressesWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.registerFromAddressesInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await found.wallet.registerIdentityFromAccountAddressesWithWaitResult(
                accountIndex: input.accountIndex,
                amountCredits: input.amountCredits,
                identityIndex: input.identityIndex,
                identityPubkeys: input.keys,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(written.value.identityId), evidence: written.evidence)
        }
    }

    @objc(trackedAssetLocks:walletId:resolve:reject:)
    public func trackedAssetLocks(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let ids = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try DashSdkCalls.entry(ids.manager).manager.trackedAssetLocks(for: ids.wallet).map(Marshal.trackedAssetLock)
        }
    }

    @objc(unfinishedAssetLocks:walletId:resolve:reject:)
    public func unfinishedAssetLocks(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let ids = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(ids).wallet.unfinishedAssetLocks().map(Marshal.unfinishedAssetLock)
        }
    }

    @objc(refreshUnfinishedAssetLocks:walletId:resolve:reject:)
    public func refreshUnfinishedAssetLocks(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let ids = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let refresh = try await Self.lookUp(ids).wallet.refreshUnfinishedAssetLocks()
            return ["readFailed": refresh.readFailed, "notServed": refresh.notServed]
        }
    }

    /// Which lock may be acknowledged is the wallet's to say.
    @objc(acknowledgeUnfinishedAssetLock:walletId:outPoint:resolve:reject:)
    public func acknowledgeUnfinishedAssetLock(
        _ managerId: Any?, walletId: Any?, outPoint: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             outPoint: try Arguments.builtOutPoint(outPoint, "outPoint"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(input.ids).wallet.acknowledgeUnfinishedAssetLock(outPoint: input.outPoint)
            return nil
        }
    }

    /// The arguments of `resumeIdentityWithAssetLock` and its
    /// `...WithWaitResult` sibling. `keySet.identityIndex` is the call's one
    /// slot, passed as the Swift call's `identityIndex` with `keySet.keys`.
    /// This module checks nothing: the wallet refuses a slot that is not the
    /// tracked lock's (code 114) and keys not derived at it (code 115) before
    /// the lock is used, for every host.
    private static func resumeIdentityInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, txid: Data, vout: UInt32,
            keySet: (identityIndex: UInt32, keys: [ManagedPlatformWallet.IdentityPubkey]))
    {
        let given = try Arguments.Object(args, "args")
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let txid = try given.read.txid("outPointTxid")
        let vout = try given.read.number("outPointVout")
        let keySet = try Arguments.registrationKeySet(given.fields["keySet"], given.path("keySet"))
        return (ids: ids, txid: txid, vout: vout, keySet: keySet)
    }

    @objc(resumeIdentityWithAssetLock:walletId:args:resolve:reject:)
    public func resumeIdentityWithAssetLock(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.resumeIdentityInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let (identityId, _) = try await found.wallet.resumeIdentityWithAssetLock(
                outPointTxid: input.txid,
                outPointVout: input.vout,
                identityIndex: input.keySet.identityIndex,
                identityPubkeys: input.keySet.keys,
                signer: signer)
            return DashSdkMarshal.hex(identityId)
        }
    }

    @objc(resumeIdentityWithAssetLockWithWaitResult:walletId:args:resolve:reject:)
    public func resumeIdentityWithAssetLockWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.resumeIdentityInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await found.wallet.resumeIdentityWithAssetLockWithWaitResult(
                outPointTxid: input.txid,
                outPointVout: input.vout,
                identityIndex: input.keySet.identityIndex,
                identityPubkeys: input.keySet.keys,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(written.value.0), evidence: written.evidence)
        }
    }

    // MARK: - Identities on the device

    /// The wallet's `PersistentIdentity` rows, read from the manager's
    /// SwiftData container through the wallet row's `identities`.
    @objc(storedIdentities:walletId:resolve:reject:)
    public func storedIdentities(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let ids = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let walletBytes = ids.wallet
            let context = ModelContext(try DashSdkCalls.entry(ids.manager).modelContainer)
            let wallets = try context.fetch(FetchDescriptor<PersistentWallet>(
                predicate: #Predicate { $0.walletId == walletBytes }))
            let rows = wallets.first?.identities ?? []
            return rows.sorted { $0.identityIndex < $1.identityIndex }.map(Marshal.storedIdentity)
        }
    }

    /// The identity's `PersistentPublicKey` rows, through its
    /// `PersistentIdentity` row's `publicKeys`.
    @objc(storedIdentityKeys:identityId:resolve:reject:)
    public func storedIdentityKeys(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let identityBytes = input.identity
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let identities = try context.fetch(FetchDescriptor<PersistentIdentity>(
                predicate: #Predicate { $0.identityId == identityBytes }))
            let keys = identities.first?.publicKeys ?? []
            return keys
                .sorted { UInt32(bitPattern: $0.keyId) < UInt32(bitPattern: $1.keyId) }
                .map(Marshal.storedIdentityKey)
        }
    }

    @objc(refreshIdentity:walletId:identityId:resolve:reject:)
    public func refreshIdentity(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(input.ids).wallet.refreshIdentity(identityId: input.identity)
            return nil
        }
    }

    @objc(fetchIdentity:identityId:resolve:reject:)
    public func fetchIdentity(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             identity: try DashSdkArguments.string(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let json: [String: Any] = try await DashSdkCalls.entry(input.manager).sdk.identityGet(
                identityId: input.identity)
            return try Marshal.jsonText(json)
        }
    }

    @objc(previewIdentityRegistrationKeys:walletId:options:resolve:reject:)
    public func previewIdentityRegistrationKeys(
        _ managerId: Any?, walletId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkArguments.object(options, "options")
            return (
                ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
                startIndex: try given.optionalNumber("startIndex"),
                count: try given.optionalNumber("count"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.lookUp(input.ids).wallet
            // Only what the host passed is passed: an omitted start keeps the
            // Swift SDK's default.
            let previews = if let startIndex = input.startIndex {
                try wallet.previewIdentityRegistrationKeys(startIndex: startIndex, count: input.count)
            } else {
                try wallet.previewIdentityRegistrationKeys(count: input.count)
            }
            return previews.map(Marshal.registrationKeyPreview)
        }
    }

    @objc(removeIdentityFromDevice:identityId:resolve:reject:)
    public func removeIdentityFromDevice(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let removed = try DashSdkCalls.entry(input.manager).manager.removeIdentityFromLiveWallets(
                identityId: input.identity)
            // The Swift SDK deletes no Keychain item, so it reports none left.
            return ["wasManaged": removed, "keysLeft": NSNull()] as [String: Any]
        }
    }

    // MARK: - Credits

    /// The arguments of `topUpIdentityFromAddresses` and its
    /// `...WithWaitResult` sibling.
    private static func topUpFromAddressesInput(
        _ managerId: Any?, _ walletId: Any?, _ identityId: Any?, _ inputs: Any?
    ) throws -> (ids: Ids, identity: Data, inputs: [ManagedPlatformWallet.IdentityAddressInput]) {
        (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
         identity: try DashSdkCalls.id(identityId, "identityId"),
         inputs: try Arguments.addressCreditsList(inputs, "inputs").map {
             ManagedPlatformWallet.IdentityAddressInput(
                 addressType: $0.addressType, hash: $0.hash, credits: $0.credits)
         })
    }

    @objc(topUpIdentityFromAddresses:walletId:identityId:inputs:resolve:reject:)
    public func topUpIdentityFromAddresses(
        _ managerId: Any?, walletId: Any?, identityId: Any?, inputs: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.topUpFromAddressesInput(managerId, walletId, identityId, inputs)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let balance = try await found.wallet.topUpIdentityFromAddresses(
                identityId: input.identity, inputs: input.inputs, addressSigner: signer)
            return DashSdkMarshal.decimal(balance)
        }
    }

    @objc(topUpIdentityFromAddressesWithWaitResult:walletId:identityId:inputs:resolve:reject:)
    public func topUpIdentityFromAddressesWithWaitResult(
        _ managerId: Any?, walletId: Any?, identityId: Any?, inputs: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.topUpFromAddressesInput(managerId, walletId, identityId, inputs)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await found.wallet.topUpIdentityFromAddressesWithWaitResult(
                identityId: input.identity, inputs: input.inputs, addressSigner: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `topUpIdentityFromAccountAddresses` and its
    /// `...WithWaitResult` sibling. An omitted `feeReserveCredits` is 0,
    /// Rust's own minimum.
    private static func topUpFromAccountAddressesInput(
        _ managerId: Any?, _ walletId: Any?, _ identityId: Any?, _ args: Any?
    ) throws -> (ids: Ids, identity: Data, accountIndex: UInt32, amountCredits: UInt64, feeReserveCredits: UInt64) {
        let given = try Arguments.Object(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            identity: try DashSdkCalls.id(identityId, "identityId"),
            accountIndex: try given.read.number("accountIndex"),
            amountCredits: try given.read.uint64("amountCredits"),
            feeReserveCredits: try given.optionalUInt64("feeReserveCredits") ?? 0)
    }

    @objc(topUpIdentityFromAccountAddresses:walletId:identityId:args:resolve:reject:)
    public func topUpIdentityFromAccountAddresses(
        _ managerId: Any?, walletId: Any?, identityId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.topUpFromAccountAddressesInput(managerId, walletId, identityId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let balance = try await found.wallet.topUpIdentityFromAccountAddresses(
                identityId: input.identity,
                accountIndex: input.accountIndex,
                amountCredits: input.amountCredits,
                feeReserveCredits: input.feeReserveCredits,
                signer: signer)
            return DashSdkMarshal.decimal(balance)
        }
    }

    @objc(topUpIdentityFromAccountAddressesWithWaitResult:walletId:identityId:args:resolve:reject:)
    public func topUpIdentityFromAccountAddressesWithWaitResult(
        _ managerId: Any?, walletId: Any?, identityId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.topUpFromAccountAddressesInput(managerId, walletId, identityId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await found.wallet.topUpIdentityFromAccountAddressesWithWaitResult(
                identityId: input.identity,
                accountIndex: input.accountIndex,
                amountCredits: input.amountCredits,
                feeReserveCredits: input.feeReserveCredits,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `topUpIdentityFromCore` and its `...WithWaitResult`
    /// sibling.
    private static func topUpFromCoreInput(
        _ managerId: Any?, _ walletId: Any?, _ identityId: Any?, _ args: Any?
    ) throws -> (ids: Ids, identity: Data, amountDuffs: UInt64, accountIndex: UInt32) {
        let given = try DashSdkArguments.object(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            identity: try DashSdkCalls.id(identityId, "identityId"),
            amountDuffs: try given.uint64("amountDuffs"),
            accountIndex: try given.number("accountIndex"))
    }

    @objc(topUpIdentityFromCore:walletId:identityId:args:resolve:reject:)
    public func topUpIdentityFromCore(
        _ managerId: Any?, walletId: Any?, identityId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.topUpFromCoreInput(managerId, walletId, identityId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let balance = try await Self.lookUp(input.ids).wallet.topUpIdentityWithFunding(
                identityId: input.identity, amountDuffs: input.amountDuffs, accountIndex: input.accountIndex)
            return DashSdkMarshal.decimal(balance)
        }
    }

    @objc(topUpIdentityFromCoreWithWaitResult:walletId:identityId:args:resolve:reject:)
    public func topUpIdentityFromCoreWithWaitResult(
        _ managerId: Any?, walletId: Any?, identityId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.topUpFromCoreInput(managerId, walletId, identityId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let written = try await Self.lookUp(input.ids).wallet.topUpIdentityWithFundingWithWaitResult(
                identityId: input.identity, amountDuffs: input.amountDuffs, accountIndex: input.accountIndex)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `resumeTopUpWithAssetLock` and its
    /// `...WithWaitResult` sibling.
    private static func resumeTopUpInput(
        _ managerId: Any?, _ walletId: Any?, _ identityId: Any?, _ outPoint: Any?
    ) throws -> (ids: Ids, identity: Data, outPoint: (txid: Data, vout: UInt32)) {
        (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
         identity: try DashSdkCalls.id(identityId, "identityId"),
         outPoint: try Arguments.outPoint(outPoint, "outPoint"))
    }

    @objc(resumeTopUpWithAssetLock:walletId:identityId:outPoint:resolve:reject:)
    public func resumeTopUpWithAssetLock(
        _ managerId: Any?, walletId: Any?, identityId: Any?, outPoint: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.resumeTopUpInput(managerId, walletId, identityId, outPoint)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let balance = try await Self.lookUp(input.ids).wallet.resumeTopUpWithAssetLock(
                identityId: input.identity, outPointTxid: input.outPoint.txid, outPointVout: input.outPoint.vout)
            return DashSdkMarshal.decimal(balance)
        }
    }

    @objc(resumeTopUpWithAssetLockWithWaitResult:walletId:identityId:outPoint:resolve:reject:)
    public func resumeTopUpWithAssetLockWithWaitResult(
        _ managerId: Any?, walletId: Any?, identityId: Any?, outPoint: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.resumeTopUpInput(managerId, walletId, identityId, outPoint)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let written = try await Self.lookUp(input.ids).wallet.resumeTopUpWithAssetLockWithWaitResult(
                identityId: input.identity, outPointTxid: input.outPoint.txid, outPointVout: input.outPoint.vout)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `resumeTopUpToRecordedRecipient` and its
    /// `...WithWaitResult` sibling.
    private static func resumeToRecordedRecipientInput(_ managerId: Any?, _ walletId: Any?, _ outPoint: Any?) throws
        -> (ids: Ids, outPoint: (txid: Data, vout: UInt32))
    {
        (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
         outPoint: try Arguments.outPoint(outPoint, "outPoint"))
    }

    @objc(resumeTopUpToRecordedRecipient:walletId:outPoint:resolve:reject:)
    public func resumeTopUpToRecordedRecipient(
        _ managerId: Any?, walletId: Any?, outPoint: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.resumeToRecordedRecipientInput(managerId, walletId, outPoint)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let result = try await Self.lookUp(input.ids).wallet.resumeTopUpToRecordedRecipient(
                outPointTxid: input.outPoint.txid, outPointVout: input.outPoint.vout)
            return [
                "identityId": DashSdkMarshal.hex(result.identityId),
                "newBalance": DashSdkMarshal.decimal(result.newBalance),
            ]
        }
    }

    @objc(resumeTopUpToRecordedRecipientWithWaitResult:walletId:outPoint:resolve:reject:)
    public func resumeTopUpToRecordedRecipientWithWaitResult(
        _ managerId: Any?, walletId: Any?, outPoint: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.resumeToRecordedRecipientInput(managerId, walletId, outPoint)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let written = try await Self.lookUp(input.ids).wallet.resumeTopUpToRecordedRecipientWithWaitResult(
                outPointTxid: input.outPoint.txid, outPointVout: input.outPoint.vout)
            let paid: [String: Any] = [
                "identityId": DashSdkMarshal.hex(written.value.identityId),
                "newBalance": DashSdkMarshal.decimal(written.value.newBalance),
            ]
            return DashSdkBatchMarshal.walletWriteResult(value: paid, evidence: written.evidence)
        }
    }

    @objc(assignTopUpRecipient:walletId:args:resolve:reject:)
    public func assignTopUpRecipient(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try Arguments.Object(args, "args")
            return (
                ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
                txid: try given.read.txid("outPointTxid"),
                vout: try given.read.number("outPointVout"),
                identity: try given.read.id("identityId"),
                acknowledge: try given.bool("acknowledgeUnknownConsumption"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(input.ids).wallet.assignTopUpRecipient(
                outPointTxid: input.txid,
                outPointVout: input.vout,
                identityId: input.identity,
                acknowledgeUnknownConsumption: input.acknowledge)
            return nil
        }
    }

    /// The arguments of `transferCredits` and its `...WithWaitResult` sibling.
    private static func transferInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, from: Data, to: Data, amount: UInt64)
    {
        let given = try DashSdkArguments.object(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            from: try given.id("fromIdentityId"),
            to: try given.id("toIdentityId"),
            amount: try given.uint64("amount"))
    }

    @objc(transferCredits:walletId:args:resolve:reject:)
    public func transferCredits(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.transferInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            try await found.wallet.transferCredits(
                fromIdentityId: input.from, toIdentityId: input.to, amount: input.amount,
                signer: signer)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(transferCreditsWithWaitResult:walletId:args:resolve:reject:)
    public func transferCreditsWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.transferInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let evidence = try await found.wallet.transferCreditsWithWaitResult(
                fromIdentityId: input.from, toIdentityId: input.to, amount: input.amount,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `transferCreditsToAddresses` and its
    /// `...WithWaitResult` sibling.
    private static func transferToAddressesInput(
        _ managerId: Any?, _ walletId: Any?, _ fromIdentityId: Any?, _ destinations: Any?
    ) throws -> (ids: Ids, from: Data, destinations: [PlatformAddressDestinationCredit]) {
        (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
         from: try DashSdkCalls.id(fromIdentityId, "fromIdentityId"),
         destinations: try Arguments.destinationCredits(destinations, "destinations"))
    }

    @objc(transferCreditsToAddresses:walletId:fromIdentityId:destinations:resolve:reject:)
    public func transferCreditsToAddresses(
        _ managerId: Any?, walletId: Any?, fromIdentityId: Any?, destinations: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.transferToAddressesInput(managerId, walletId, fromIdentityId, destinations)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let remaining = try await found.wallet.transferCreditsToAddresses(
                fromIdentityId: input.from, destinations: input.destinations, signer: signer)
            return DashSdkMarshal.decimal(remaining)
        }
    }

    @objc(transferCreditsToAddressesWithWaitResult:walletId:fromIdentityId:destinations:resolve:reject:)
    public func transferCreditsToAddressesWithWaitResult(
        _ managerId: Any?, walletId: Any?, fromIdentityId: Any?, destinations: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.transferToAddressesInput(managerId, walletId, fromIdentityId, destinations)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let written = try await found.wallet.transferCreditsToAddressesWithWaitResult(
                fromIdentityId: input.from, destinations: input.destinations, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `withdrawCredits` and its `...WithWaitResult` sibling.
    private static func withdrawInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws
        -> (ids: Ids, identity: Data, amount: UInt64, toAddress: String)
    {
        let given = try DashSdkArguments.object(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            identity: try given.id("identityId"),
            amount: try given.uint64("amount"),
            toAddress: try given.string("toAddress"))
    }

    @objc(withdrawCredits:walletId:args:resolve:reject:)
    public func withdrawCredits(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.withdrawInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            try await found.wallet.withdrawCredits(
                identityId: input.identity, amount: input.amount, toAddress: input.toAddress,
                signer: signer)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(withdrawCreditsWithWaitResult:walletId:args:resolve:reject:)
    public func withdrawCreditsWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.withdrawInput(managerId, walletId, args) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let evidence = try await found.wallet.withdrawCreditsWithWaitResult(
                identityId: input.identity, amount: input.amount, toAddress: input.toAddress,
                signer: signer)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    @objc(identityWithdrawals:walletId:identityId:resolve:reject:)
    public func identityWithdrawals(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(input.ids).wallet.identityWithdrawals(identityId: input.identity)
                .map(Marshal.withdrawal)
        }
    }

    // MARK: - Keys

    @objc(identityNeedsClassicalDashPayKeys:walletId:identityId:resolve:reject:)
    public func identityNeedsClassicalDashPayKeys(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(input.ids).wallet.identityNeedsClassicalDashPayKeys(identityId: input.identity)
        }
    }

    @objc(prepareClassicalDashPayKeys:walletId:identityId:resolve:reject:)
    public func prepareClassicalDashPayKeys(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // The Swift SDK stores the private keys in the Keychain inside the
            // call and returns the public rows.
            try await Self.lookUp(input.ids).wallet.prePersistClassicalDashPayKeys(identityId: input.identity)
                .map(Marshal.identityKey)
        }
    }

    @objc(identityNeedsKeyExchangeKeys:walletId:identityId:resolve:reject:)
    public func identityNeedsKeyExchangeKeys(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await Self.lookUp(input.ids).wallet.identityNeedsKeyExchangeKeys(identityId: input.identity)
        }
    }

    @objc(prepareKeyExchangeKeys:walletId:identityId:resolve:reject:)
    public func prepareKeyExchangeKeys(
        _ managerId: Any?, walletId: Any?, identityId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             identity: try DashSdkCalls.id(identityId, "identityId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // As for the classical keys: the Swift SDK stores the private keys
            // in the Keychain inside the call and returns the public rows.
            try await Self.lookUp(input.ids).wallet.prePersistKeyExchangeKeys(identityId: input.identity)
                .map(Marshal.identityKey)
        }
    }

    /// The arguments of `updateIdentity` and its `...WithWaitResult` sibling.
    private static func updateInput(_ managerId: Any?, _ walletId: Any?, _ identityId: Any?, _ args: Any?) throws
        -> (
            ids: Ids, identity: Data, add: [ManagedPlatformWallet.IdentityPubkey], external: [UInt32],
            disable: [UInt32]
        )
    {
        let given = try Arguments.Object(args, "args")
        return (
            ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
            identity: try DashSdkCalls.id(identityId, "identityId"),
            add: try given.identityKeys("addPublicKeys"),
            external: try given.optionalNumbers("externalKeyIds"),
            disable: try given.numbers("disablePublicKeyIds"))
    }

    @objc(updateIdentity:walletId:identityId:args:resolve:reject:)
    public func updateIdentity(
        _ managerId: Any?, walletId: Any?, identityId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.updateInput(managerId, walletId, identityId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            try await found.wallet.updateIdentity(
                identityId: input.identity, addPublicKeys: input.add, externalKeyIds: input.external,
                disablePublicKeyIds: input.disable, signer: signer)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(updateIdentityWithWaitResult:walletId:identityId:args:resolve:reject:)
    public func updateIdentityWithWaitResult(
        _ managerId: Any?, walletId: Any?, identityId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.updateInput(managerId, walletId, identityId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let evidence = try await found.wallet.updateIdentityWithWaitResult(
                identityId: input.identity, addPublicKeys: input.add, externalKeyIds: input.external,
                disablePublicKeyIds: input.disable, signer: signer)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    @objc(previewIdentityKeyLimitsUpdate:walletId:args:resolve:reject:)
    public func previewIdentityKeyLimitsUpdate(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try Arguments.Object(args, "args")
            return (
                ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
                identity: try given.read.id("identityId"),
                keyId: try given.read.number("keyId"),
                addBudget: try given.optionalUInt64("addBudget"),
                expiresAt: try given.optionalUInt64("expiresAt"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let preview = try await found.wallet.previewIdentityKeyLimitsUpdate(
                identityId: input.identity, keyId: input.keyId, addBudget: input.addBudget,
                expiresAt: input.expiresAt, signer: signer)
            return Marshal.keyLimitsPreview(preview)
        }
    }

    /// The arguments of `updateIdentityKeyLimitsAsReviewed` and its
    /// `...WithWaitResult` sibling.
    private static func keyLimitsAsReviewedInput(_ managerId: Any?, _ walletId: Any?, _ preview: Any?) throws
        -> (ids: Ids, preview: ManagedPlatformWallet.IdentityKeyLimitsUpdatePreview)
    {
        (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
         preview: try Arguments.keyLimitsPreview(preview, "preview"))
    }

    @objc(updateIdentityKeyLimitsAsReviewed:walletId:preview:resolve:reject:)
    public func updateIdentityKeyLimitsAsReviewed(
        _ managerId: Any?, walletId: Any?, preview: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.keyLimitsAsReviewedInput(managerId, walletId, preview)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            try await found.wallet.updateIdentityKeyLimits(asReviewed: input.preview, signer: signer)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(updateIdentityKeyLimitsAsReviewedWithWaitResult:walletId:preview:resolve:reject:)
    public func updateIdentityKeyLimitsAsReviewedWithWaitResult(
        _ managerId: Any?, walletId: Any?, preview: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.keyLimitsAsReviewedInput(managerId, walletId, preview)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let found = try Self.lookUp(input.ids)
            let signer = Self.signer(found.entry)
            defer { withExtendedLifetime(signer) {} }
            let evidence = try await found.wallet.updateIdentityKeyLimitsWithWaitResult(
                asReviewed: input.preview, signer: signer)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    @objc(fetchKeysRemainingBudgets:identityId:keyIds:resolve:reject:)
    public func fetchKeysRemainingBudgets(
        _ managerId: Any?, identityId: Any?, keyIds: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             identity: try DashSdkArguments.string(identityId, "identityId"),
             keyIds: try DashSdkArguments.numbers(keyIds, "keyIds"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let budgets = try await DashSdkCalls.entry(input.manager).sdk.fetchKeysRemainingBudgets(
                identityId: input.identity, keyIds: input.keyIds)
            return Marshal.remainingBudgets(budgets)
        }
    }

    /// The signer's own preflight over the manager's SwiftData container:
    /// a stored private key the key's row names, one stored under its public
    /// key, or its derivation path and the wallet's mnemonic.
    @objc(hasIdentityPrivateKey:publicKey:resolve:reject:)
    public func hasIdentityPrivateKey(
        _ managerId: Any?, publicKey: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             publicKey: try DashSdkArguments.bytes(try DashSdkArguments.string(publicKey, "publicKey"), "publicKey"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let signer = Self.signer(try DashSdkCalls.entry(input.manager))
            return withExtendedLifetime(signer) { signer.canSign(identityPublicKey: input.publicKey) }
        }
    }

    /// Not available: SwiftExampleApp reveals no identity private key, so the
    /// module gives iOS no reveal. The argument is still read first.
    @objc(revealIdentityPrivateKey:publicKey:resolve:reject:)
    public func revealIdentityPrivateKey(
        _ managerId: Any?, publicKey: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             publicKey: try DashSdkArguments.bytes(try DashSdkArguments.string(publicKey, "publicKey"), "publicKey"))
        }) != nil else { return }
        DashSdkCalls.run(resolve, reject) {
            throw DashSdkBridgeError(
                "revealIdentityPrivateKey is not available on iOS: SwiftExampleApp reveals no identity private key")
        }
    }

    // MARK: - Identity queries

    /// The manager id and one string argument of a query.
    private static func query(_ managerId: Any?, _ value: Any?, _ name: String) throws -> (manager: String, text: String) {
        (manager: try DashSdkArguments.string(managerId, "managerId"), text: try DashSdkArguments.string(value, name))
    }

    @objc(getIdentityKeys:identityId:resolve:reject:)
    public func getIdentityKeys(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.query(managerId, identityId, "identityId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try Marshal.jsonText(try await DashSdkCalls.entry(input.manager).sdk.identityGetKeys(identityId: input.text))
        }
    }

    @objc(getIdentitiesContractKeys:args:resolve:reject:)
    public func getIdentitiesContractKeys(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try Arguments.Object(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                identityIds: try given.strings("identityIds"),
                contractId: try given.read.string("contractId"),
                documentType: try given.read.optionalString("documentType"),
                purposes: try given.numbers("purposes"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let json: [String: Any] = try await DashSdkCalls.entry(input.manager).sdk.identityGetContractKeys(
                identityIds: input.identityIds,
                contractId: input.contractId,
                documentType: input.documentType,
                purposes: input.purposes.map { String($0) })
            return try Marshal.jsonText(json)
        }
    }

    @objc(getIdentityNonce:identityId:resolve:reject:)
    public func getIdentityNonce(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.query(managerId, identityId, "identityId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try await DashSdkCalls.entry(input.manager).sdk.identityGetNonce(identityId: input.text))
        }
    }

    @objc(getIdentityContractNonce:identityId:contractId:resolve:reject:)
    public func getIdentityContractNonce(
        _ managerId: Any?, identityId: Any?, contractId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (query: try Self.query(managerId, identityId, "identityId"),
             contractId: try DashSdkArguments.string(contractId, "contractId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try await DashSdkCalls.entry(input.query.manager).sdk.identityGetContractNonce(
                identityId: input.query.text, contractId: input.contractId))
        }
    }

    @objc(getIdentityBalance:identityId:resolve:reject:)
    public func getIdentityBalance(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.query(managerId, identityId, "identityId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try await DashSdkCalls.entry(input.manager).sdk.identityGetBalance(
                identityId: input.text))
        }
    }

    @objc(getIdentitiesBalances:identityIds:resolve:reject:)
    public func getIdentitiesBalances(
        _ managerId: Any?, identityIds: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             identityIds: try Arguments.array(identityIds, "identityIds").enumerated().map { index, element in
                 try DashSdkCalls.id(element, "identityIds[\(index)]")
             })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // The Swift SDK's balance read takes Base58 ids only, and keys its
            // answer by the id as given.
            let balances = try await DashSdkCalls.entry(input.manager).sdk.identityGetBalances(
                identityIds: input.identityIds.map { $0.toBase58String() })
            // In the order asked; the Swift SDK leaves out an id it could not read.
            return input.identityIds.compactMap { id -> [String: Any]? in
                balances[id.toBase58String()].map {
                    ["identityId": DashSdkMarshal.hex(id), "balance": DashSdkMarshal.decimal($0)]
                }
            }
        }
    }

    @objc(getIdentityBalanceAndRevision:identityId:resolve:reject:)
    public func getIdentityBalanceAndRevision(
        _ managerId: Any?, identityId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.query(managerId, identityId, "identityId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try Marshal.jsonText(
                try await DashSdkCalls.entry(input.manager).sdk.identityGetBalanceAndRevision(identityId: input.text))
        }
    }

    @objc(getIdentityByPublicKeyHash:publicKeyHash:resolve:reject:)
    public func getIdentityByPublicKeyHash(
        _ managerId: Any?, publicKeyHash: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.query(managerId, publicKeyHash, "publicKeyHash") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try Marshal.jsonText(
                try await DashSdkCalls.entry(input.manager).sdk.identityGetByPublicKeyHash(publicKeyHash: input.text))
        }
    }

    @objc(getIdentitiesByNonUniquePublicKeyHash:publicKeyHash:startAfter:resolve:reject:)
    public func getIdentitiesByNonUniquePublicKeyHash(
        _ managerId: Any?, publicKeyHash: Any?, startAfter: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (query: try Self.query(managerId, publicKeyHash, "publicKeyHash"),
             startAfter: try DashSdkArguments.optionalString(startAfter, "startAfter"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try Marshal.jsonText(try await DashSdkCalls.entry(input.query.manager).sdk.identityGetByNonUniquePublicKeyHash(
                publicKeyHash: input.query.text, startAfter: input.startAfter))
        }
    }
}
