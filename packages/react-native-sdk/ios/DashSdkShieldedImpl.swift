import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkShielded` (the shielded
/// area), for its Objective-C++ class only (`ios/DashSdkShielded.mm`); hosts
/// call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkShielded.ts` first (`DashSdkShieldedFields` for an
/// object argument), then makes one SDK call on the main actor, where
/// `PlatformWalletManager` lives, on the manager `DashSdkCalls.entry` finds.
/// The calls are the manager's, which take the wallet id themselves. A call
/// that spends notes passes a fresh `MnemonicResolver()`, as the module's
/// other shielded spends do; an identity-signed call passes
/// `KeychainSigner(modelContainer:network:)` of the manager.
@objc(DashSdkShieldedImpl)
public final class DashSdkShieldedImpl: NSObject, Sendable {
    /// Delivers one `NativeShieldedEvent` to this instance's JavaScript,
    /// through the Objective-C++ class's `DashSdkEmitGate`. Safe from any
    /// thread.
    private let emit: @Sendable (NSDictionary) -> Void

    @objc public init(emit: @escaping @Sendable (NSDictionary) -> Void) {
        self.emit = emit
        super.init()
    }

    /// The module is going away. It holds nothing per manager: a call still
    /// running ends by itself, and its events stop at the closed gate.
    @objc public func invalidate() {}

    /// The manager id and an object argument most methods take.
    private static func managerAndArgs(
        _ managerId: Any?, _ args: Any?
    ) throws -> (manager: String, args: DashSdkShieldedFields) {
        (manager: try DashSdkArguments.string(managerId, "managerId"),
         args: try DashSdkShieldedFields.of(args, "args"))
    }

    /// The identity signer of a manager, as the module's other identity-signed calls build it.
    @MainActor
    private static func identitySigner(_ entry: DashSdkManagerEntry) -> KeychainSigner {
        KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
    }

    // MARK: - Prover and fees

    @objc(isShieldedProverReady:reject:)
    public func isShieldedProverReady(_ resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        DashSdkCalls.run(resolve, reject) {
            PlatformWalletManager.isShieldedProverReady
        }
    }

    @objc(warmUpShieldedProver:reject:)
    public func warmUpShieldedProver(_ resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject) {
        DashSdkCalls.run(resolve, reject) {
            await PlatformWalletManager.warmUpShieldedProver()
            return nil
        }
    }

    @objc(estimateShieldedFee:kind:numActions:resolve:reject:)
    public func estimateShieldedFee(
        _ managerId: Any?, kind: Any?, numActions: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { () throws -> (manager: String, kind: String, numActions: UInt32) in
            let manager = try DashSdkArguments.string(managerId, "managerId")
            let name = try DashSdkArguments.string(kind, "kind")
            // Checked here; converted again on the main actor, since the
            // Swift SDK's `ShieldedFeeKind` is not `Sendable`.
            _ = try DashSdkShieldedMarshal.feeKind(name, "kind")
            return (manager: manager,
                    kind: name,
                    numActions: try DashSdkArguments.number(numActions, "numActions"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let fee = try DashSdkCalls.entry(input.manager).manager.estimateShieldedFee(
                kind: try DashSdkShieldedMarshal.feeKind(input.kind, "kind"), numActions: Int(input.numActions))
            return DashSdkMarshal.decimal(fee)
        }
    }

    // MARK: - Spends from the pool

    /// The arguments of `shieldedUnshield` and its `...WithWaitResult` sibling.
    private static func unshieldInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, address: String, amount: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            address: try given.string("toPlatformAddress"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldedUnshield:args:resolve:reject:)
    public func shieldedUnshield(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.unshieldInput(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.shieldedUnshield(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                toPlatformAddress: input.address,
                amount: input.amount)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedUnshieldWithWaitResult:args:resolve:reject:)
    public func shieldedUnshieldWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.unshieldInput(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await DashSdkCalls.entry(input.manager).manager.shieldedUnshieldWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                toPlatformAddress: input.address,
                amount: input.amount)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedWithdraw` and its `...WithWaitResult` sibling.
    private static func withdrawInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, address: String, amount: UInt64, feeRate: UInt32?
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            address: try given.string("toCoreAddress"),
            amount: try given.uint64("amount"),
            feeRate: try given.optionalNumber("coreFeePerByte"))
    }

    @objc(shieldedWithdraw:args:resolve:reject:)
    public func shieldedWithdraw(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.withdrawInput(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            // Omitted: the default the Swift SDK's own parameter has.
            try await DashSdkCalls.entry(input.manager).manager.shieldedWithdraw(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                toCoreAddress: input.address,
                amount: input.amount,
                coreFeePerByte: input.feeRate ?? WithdrawalFees.defaultCoreFeePerByte)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedWithdrawWithWaitResult:args:resolve:reject:)
    public func shieldedWithdrawWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.withdrawInput(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await DashSdkCalls.entry(input.manager).manager.shieldedWithdrawWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                toCoreAddress: input.address,
                amount: input.amount,
                coreFeePerByte: input.feeRate ?? WithdrawalFees.defaultCoreFeePerByte)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedIdentityTopUpFromPool` and its
    /// `...WithWaitResult` sibling.
    private static func topUpInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, identity: Data, amount: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            identity: try given.id("identityId"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldedIdentityTopUpFromPool:args:resolve:reject:)
    public func shieldedIdentityTopUpFromPool(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.topUpInput(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.shieldedIdentityTopUpFromPool(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityId: input.identity,
                amount: input.amount)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedIdentityTopUpFromPoolWithWaitResult:args:resolve:reject:)
    public func shieldedIdentityTopUpFromPoolWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.topUpInput(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await DashSdkCalls.entry(input.manager).manager
                .shieldedIdentityTopUpFromPoolWithWaitResult(
                    walletId: input.wallet,
                    resolver: MnemonicResolver(),
                    account: input.account,
                    identityId: input.identity,
                    amount: input.amount)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedIdentityCreateFromPool` and its
    /// `...WithWaitResult` sibling.
    private static func createInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, identityIndex: UInt32,
        keys: [ManagedPlatformWallet.IdentityPubkey], denomination: UInt64, fallback: Data
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            identityIndex: try given.number("identityIndex"),
            keys: try given.objects("keys").map(DashSdkShieldedMarshal.identityPubkey),
            denomination: try given.uint64("denomination"),
            fallback: try given.bytes("fallbackAddress"))
    }

    @objc(shieldedIdentityCreateFromPool:args:resolve:reject:)
    public func shieldedIdentityCreateFromPool(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.createInput(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let identityId = try await entry.manager.shieldedIdentityCreateFromPool(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityIndex: input.identityIndex,
                identityPubkeys: input.keys,
                denomination: input.denomination,
                sendToAddressOnCreationFailure: input.fallback,
                identitySigner: identitySigner)
            return DashSdkMarshal.hex(identityId)
        }
    }

    @objc(shieldedIdentityCreateFromPoolWithWaitResult:args:resolve:reject:)
    public func shieldedIdentityCreateFromPoolWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try Self.createInput(managerId, args) }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let written = try await entry.manager.shieldedIdentityCreateFromPoolWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityIndex: input.identityIndex,
                identityPubkeys: input.keys,
                denomination: input.denomination,
                sendToAddressOnCreationFailure: input.fallback,
                identitySigner: identitySigner)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.hex(written.value), evidence: written.evidence)
        }
    }

    // MARK: - Identity debit recovery

    @objc(shieldedIdentityDebitRecoveryRecords:walletId:resolve:reject:)
    public func shieldedIdentityDebitRecoveryRecords(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let records = try await DashSdkCalls.entry(input.manager).manager.shieldedIdentityDebitRecoveryRecords(
                walletId: input.wallet)
            return records.map(DashSdkShieldedMarshal.recoveryRecord)
        }
    }

    @objc(abandonShieldedIdentityDebit:args:resolve:reject:)
    public func abandonShieldedIdentityDebit(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (manager, given) = try Self.managerAndArgs(managerId, args)
            return (
                manager: manager,
                wallet: try given.id("walletId"),
                account: try given.number("account"),
                activity: try given.id("activityId"),
                acknowledged: try given.bool("acknowledgePossibleExecution"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.abandonShieldedIdentityDebit(
                walletId: input.wallet,
                accountIndex: input.account,
                activityId: input.activity,
                acknowledgePossibleExecution: input.acknowledged)
            return nil
        }
    }

    // MARK: - The wallet's hold after a shielded transfer of unknown outcome

    @objc(shieldedTransferHold:walletId:resolve:reject:)
    public func shieldedTransferHold(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let hold = try await DashSdkCalls.entry(input.manager).manager.shieldedTransferHold(
                walletId: input.wallet)
            return DashSdkShieldedMarshal.transferHold(hold)
        }
    }

    @objc(releaseShieldedTransferHold:args:resolve:reject:)
    public func releaseShieldedTransferHold(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (manager, given) = try Self.managerAndArgs(managerId, args)
            return (
                manager: manager,
                wallet: try given.id("walletId"),
                account: try given.number("account"),
                activity: try given.id("activityId"),
                acknowledged: try given.bool("acknowledgePossibleExecution"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.releaseShieldedTransferHold(
                walletId: input.wallet,
                accountIndex: input.account,
                activityId: input.activity,
                acknowledgePossibleExecution: input.acknowledged)
            return nil
        }
    }

    @objc(releaseUnreadableShieldedTransferHold:args:resolve:reject:)
    public func releaseUnreadableShieldedTransferHold(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (manager, given) = try Self.managerAndArgs(managerId, args)
            return (
                manager: manager,
                wallet: try given.id("walletId"),
                acknowledged: try given.bool("acknowledgePossibleExecution"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.releaseUnreadableShieldedTransferHold(
                walletId: input.wallet,
                acknowledgePossibleExecution: input.acknowledged)
            return nil
        }
    }

    // MARK: - Funding the pool from Core

    /// The arguments of `shieldedFundFromAssetLock` and its `...WithWaitResult` sibling.
    private static func shieldedFundFromAssetLockInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, fundingAccount: UInt32, amountDuffs: UInt64, recipient: Data,
        surplus: Data?, operationId: String?
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            fundingAccount: try given.number("fundingAccount"),
            amountDuffs: try given.uint64("amountDuffs"),
            recipient: try given.shieldedAddress("recipient"),
            surplus: try given.optionalBytes("surplusOutput"),
            operationId: try given.optionalString("operationId"))
    }

    @objc(shieldedFundFromAssetLock:args:resolve:reject:)
    public func shieldedFundFromAssetLock(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedFundFromAssetLockInput(managerId, args)
        }) else { return }
        let emit = self.emit
        DashSdkCalls.run(resolve, reject) {
            // Runs on the SDK's worker thread before the lock is stored or
            // sent: it only forwards the outpoint as an event.
            let built: AssetLockBuiltHandler = { outPoint in
                emit(DashSdkShieldedMarshal.assetLockBuiltEvent(
                    managerId: input.manager, walletId: input.wallet, operationId: input.operationId,
                    outPoint: outPoint))
            }
            try await DashSdkCalls.entry(input.manager).manager.shieldedFundFromAssetLock(
                walletId: input.wallet,
                fundingAccountIndex: input.fundingAccount,
                amountDuffs: input.amountDuffs,
                recipients: [ShieldedFundFromAssetLockRecipient(recipientRaw43: input.recipient)],
                surplusOutput: input.surplus,
                onAssetLockBuilt: built)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedFundFromAssetLockWithWaitResult:args:resolve:reject:)
    public func shieldedFundFromAssetLockWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedFundFromAssetLockInput(managerId, args)
        }) else { return }
        let emit = self.emit
        DashSdkCalls.run(resolve, reject) {
            // Runs on the SDK's worker thread before the lock is stored or
            // sent: it only forwards the outpoint as an event.
            let built: AssetLockBuiltHandler = { outPoint in
                emit(DashSdkShieldedMarshal.assetLockBuiltEvent(
                    managerId: input.manager, walletId: input.wallet, operationId: input.operationId,
                    outPoint: outPoint))
            }
            let evidence = try await DashSdkCalls.entry(input.manager).manager.shieldedFundFromAssetLockWithWaitResult(
                walletId: input.wallet,
                fundingAccountIndex: input.fundingAccount,
                amountDuffs: input.amountDuffs,
                recipients: [ShieldedFundFromAssetLockRecipient(recipientRaw43: input.recipient)],
                surplusOutput: input.surplus,
                onAssetLockBuilt: built)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedResumeFundFromAssetLock` and its `...WithWaitResult` sibling.
    private static func shieldedResumeFundFromAssetLockInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, txid: Data, vout: UInt32, recipient: Data, surplus: Data?
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            txid: try given.txid("txid"),
            vout: try given.number("vout"),
            recipient: try given.shieldedAddress("recipient"),
            surplus: try given.optionalBytes("surplusOutput"))
    }

    /// `PlatformWalletManager.shieldedResumeFundFromAssetLock(walletId:outPointTxid:outPointVout:recipients:surplusOutput:)`,
    /// the display-order `txid` reversed to the wire order the SDK takes.
    @objc(shieldedResumeFundFromAssetLock:args:resolve:reject:)
    public func shieldedResumeFundFromAssetLock(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedResumeFundFromAssetLockInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.shieldedResumeFundFromAssetLock(
                walletId: input.wallet,
                outPointTxid: input.txid,
                outPointVout: input.vout,
                recipients: [ShieldedFundFromAssetLockRecipient(recipientRaw43: input.recipient)],
                surplusOutput: input.surplus)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedResumeFundFromAssetLockWithWaitResult:args:resolve:reject:)
    public func shieldedResumeFundFromAssetLockWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedResumeFundFromAssetLockInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let manager = try DashSdkCalls.entry(input.manager).manager
            let evidence = try await manager.shieldedResumeFundFromAssetLockWithWaitResult(
                walletId: input.wallet,
                outPointTxid: input.txid,
                outPointVout: input.vout,
                recipients: [ShieldedFundFromAssetLockRecipient(recipientRaw43: input.recipient)],
                surplusOutput: input.surplus)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    @objc(shieldedAssetLocks:walletId:resolve:reject:)
    public func shieldedAssetLocks(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let walletBytes = input.wallet
            // `AssetLockShieldedAddressTopUp`, the funding type the SDK
            // stores every shielded-pool funding lock under.
            let shieldedFunding = 5
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentAssetLock>(
                predicate: #Predicate { $0.walletId == walletBytes && $0.fundingTypeRaw == shieldedFunding }))
            return rows.map(DashSdkShieldedMarshal.assetLock)
        }
    }

    /// The arguments of `seedShieldedPoolNotes` and its `...WithWaitResult` sibling.
    private static func seedShieldedPoolNotesInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, target: UInt64, fundingAccount: UInt32, operationId: String?
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            target: try given.uint64("targetTotalNotes"),
            fundingAccount: try given.number("fundingAccount"),
            operationId: try given.optionalString("operationId"))
    }

    @objc(seedShieldedPoolNotes:args:resolve:reject:)
    public func seedShieldedPoolNotes(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.seedShieldedPoolNotesInput(managerId, args)
        }) else { return }
        let emit = self.emit
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.seedShieldedPoolNotes(
                walletId: input.wallet,
                account: input.account,
                targetTotalNotes: input.target,
                fundingAccountIndex: input.fundingAccount,
                progress: { progress in
                    emit(DashSdkShieldedMarshal.seedProgressEvent(
                        managerId: input.manager, walletId: input.wallet, operationId: input.operationId,
                        progress: progress))
                })
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(seedShieldedPoolNotesWithWaitResult:args:resolve:reject:)
    public func seedShieldedPoolNotesWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.seedShieldedPoolNotesInput(managerId, args)
        }) else { return }
        let emit = self.emit
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await DashSdkCalls.entry(input.manager).manager.seedShieldedPoolNotesWithWaitResult(
                walletId: input.wallet,
                account: input.account,
                targetTotalNotes: input.target,
                fundingAccountIndex: input.fundingAccount,
                progress: { progress in
                    emit(DashSdkShieldedMarshal.seedProgressEvent(
                        managerId: input.manager, walletId: input.wallet, operationId: input.operationId,
                        progress: progress))
                })
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    // MARK: - Wallet drains

    @objc(shieldedWalletDrainPreview:walletId:fundingAccount:resolve:reject:)
    public func shieldedWalletDrainPreview(
        _ managerId: Any?, walletId: Any?, fundingAccount: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                fundingAccount: try DashSdkArguments.number(fundingAccount, "fundingAccount"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let preview = try await DashSdkCalls.entry(input.manager).manager.shieldedWalletDrainPreview(
                walletId: input.wallet, fundingAccountIndex: input.fundingAccount)
            return DashSdkShieldedMarshal.drainPreview(preview)
        }
    }

    /// The arguments of `shieldedFundFromWalletDrain` and its `...WithWaitResult` sibling.
    private static func shieldedFundFromWalletDrainInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, operationId: UUID, fundingAccount: UInt32, recipient: Data,
        minimumLock: UInt64?, minimumRecipient: UInt64?
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            operationId: try given.uuid("operationId"),
            fundingAccount: try given.number("fundingAccount"),
            recipient: try given.shieldedAddress("recipient"),
            minimumLock: try given.optionalUInt64("minimumLockDuffs"),
            minimumRecipient: try given.optionalUInt64("minimumRecipientCredits"))
    }

    @objc(shieldedFundFromWalletDrain:args:resolve:reject:)
    public func shieldedFundFromWalletDrain(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedFundFromWalletDrainInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let manager = try DashSdkCalls.entry(input.manager).manager
            // The SDK call never throws: a failed drain is an outcome.
            let outcome = await manager.shieldedFundFromWalletDrain(
                walletId: input.wallet,
                operationId: input.operationId,
                fundingAccountIndex: input.fundingAccount,
                recipientRaw43: input.recipient,
                minimumLockDuffs: input.minimumLock,
                minimumRecipientCredits: input.minimumRecipient)
            return DashSdkShieldedMarshal.drainOutcome(outcome)
        }
    }

    /// Resolves with `{ outcome, evidence }`: the plain form's outcome, and the
    /// evidence only when the outcome carries no error (`null` otherwise).
    @objc(shieldedFundFromWalletDrainWithWaitResult:args:resolve:reject:)
    public func shieldedFundFromWalletDrainWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedFundFromWalletDrainInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let manager = try DashSdkCalls.entry(input.manager).manager
            // Never throws: a failed drain is an outcome, and it hands out no evidence.
            let written = await manager.shieldedFundFromWalletDrainWithWaitResult(
                walletId: input.wallet,
                operationId: input.operationId,
                fundingAccountIndex: input.fundingAccount,
                recipientRaw43: input.recipient,
                minimumLockDuffs: input.minimumLock,
                minimumRecipientCredits: input.minimumRecipient)
            return DashSdkShieldedMarshal.drainWithEvidence(written.outcome, written.evidence)
        }
    }

    @objc(shieldedWalletDrainStatus:walletId:operationId:resolve:reject:)
    public func shieldedWalletDrainStatus(
        _ managerId: Any?, walletId: Any?, operationId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                operationId: try DashSdkShieldedArguments.uuid(
                    try DashSdkArguments.string(operationId, "operationId"), "operationId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let outcome = try await DashSdkCalls.entry(input.manager).manager.shieldedWalletDrainStatus(
                walletId: input.wallet, operationId: input.operationId)
            return DashSdkShieldedMarshal.drainOutcome(outcome)
        }
    }

    @objc(walletDrainStartOffered:resolve:reject:)
    public func walletDrainStartOffered(
        _ network: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try DashSdkMarshal.network(try DashSdkArguments.string(network, "network"), "network")
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            WalletDrainRules.startOffered(on: input)
        }
    }

    @objc(walletDrainPreviewAllowsStart:resolve:reject:)
    public func walletDrainPreviewAllowsStart(
        _ status: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try DashSdkShieldedMarshal.drainPreviewStatus(try DashSdkArguments.string(status, "status"), "status")
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            WalletDrainRules.previewAllowsStart(input)
        }
    }

    @objc(walletDrainAttemptFinished:resolve:reject:)
    public func walletDrainAttemptFinished(
        _ state: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try DashSdkShieldedMarshal.drainState(try DashSdkArguments.string(state, "state"), "state")
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            WalletDrainRules.attemptFinished(input)
        }
    }

    @objc(walletDrainRecoveryAction:resolve:reject:)
    public func walletDrainRecoveryAction(
        _ args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkShieldedFields.of(args, "args")
            return (
                attemptInFlight: try given.bool("attemptInFlight"),
                lastRead: try given.optionalObject("lastRead").map(DashSdkShieldedMarshal.drainStatusRead),
                readNamedAssetLock: try given.bool("readNamedAssetLock"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            DashSdkShieldedMarshal.recoveryActionName(WalletDrainRules.recoveryAction(
                attemptInFlight: input.attemptInFlight,
                lastRead: input.lastRead,
                readNamedAssetLock: input.readNamedAssetLock))
        }
    }

    @objc(walletDrainKeepsStoredId:resolve:reject:)
    public func walletDrainKeepsStoredId(
        _ args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkShieldedFields.of(args, "args")
            return (
                read: try DashSdkShieldedMarshal.drainStatusRead(try given.object("read")),
                overlapped: try given.bool("attemptOverlappedRead"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            WalletDrainRules.keepsStoredId(after: input.read, attemptOverlappedRead: input.overlapped)
        }
    }

    @objc(walletDrainLockListing:resolve:reject:)
    public func walletDrainLockListing(
        _ args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkShieldedFields.of(args, "args")
            return (
                fundingType: try given.number("fundingType"),
                status: try given.number("status"),
                hasOperationId: try given.bool("hasOperationId"),
                hostHoldsStoredId: try given.bool("hostHoldsStoredId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let listing = WalletDrainRules.lockListingIfKnown(
                fundingTypeRaw: Int(input.fundingType),
                statusRaw: Int(input.status),
                hasOperationId: input.hasOperationId,
                hostHoldsStoredId: input.hostHoldsStoredId)
            return DashSdkMarshal.orNull(listing.map(DashSdkShieldedMarshal.lockListingName))
        }
    }

    // MARK: - Token shielded pools

    @objc(shieldedTokenPoolBalances:walletId:resolve:reject:)
    public func shieldedTokenPoolBalances(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let balances = try await DashSdkCalls.entry(input.manager).manager.shieldedTokenPoolBalances(
                walletId: input.wallet)
            return balances.map(DashSdkShieldedMarshal.tokenPoolBalance)
        }
    }

    @objc(shieldedTokenPoolWatch:walletId:contractId:tokenPosition:resolve:reject:)
    public func shieldedTokenPoolWatch(
        _ managerId: Any?, walletId: Any?, contractId: Any?, tokenPosition: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                contract: try DashSdkCalls.id(contractId, "contractId"),
                position: try DashSdkShieldedArguments.uint16(tokenPosition, "tokenPosition"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let tokenId = try await DashSdkCalls.entry(input.manager).manager.shieldedTokenPoolWatch(
                walletId: input.wallet, dataContractId: input.contract, tokenContractPosition: input.position)
            return DashSdkMarshal.hex(tokenId)
        }
    }

    @objc(shieldedTokenPoolUnwatch:walletId:tokenId:resolve:reject:)
    public func shieldedTokenPoolUnwatch(
        _ managerId: Any?, walletId: Any?, tokenId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (manager: ids.manager, wallet: ids.wallet, token: try DashSdkCalls.id(tokenId, "tokenId"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.shieldedTokenPoolUnwatch(
                walletId: input.wallet, tokenId: input.token)
            return nil
        }
    }

    @objc(shieldedTokenSpendPreview:args:resolve:reject:)
    public func shieldedTokenSpendPreview(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let (manager, given) = try Self.managerAndArgs(managerId, args)
            return (
                manager: manager,
                wallet: try given.id("walletId"),
                account: try given.number("account"),
                contract: try given.id("contractId"),
                position: try given.uint16("tokenPosition"),
                kind: try DashSdkShieldedMarshal.tokenSpendKind(try given.string("kind"), "args.kind"),
                amount: try given.uint64("amount"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let preview = try await DashSdkCalls.entry(input.manager).manager.shieldedTokenSpendPreview(
                walletId: input.wallet,
                account: input.account,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                kind: input.kind,
                amount: input.amount)
            return DashSdkShieldedMarshal.tokenSpendPreview(preview)
        }
    }

    /// The arguments of `shieldedTokenTransfer` and its `...WithWaitResult` sibling.
    private static func shieldedTokenTransferInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, contract: Data, position: UInt16, recipient: Data,
        amount: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            recipient: try given.shieldedAddress("recipient"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldedTokenTransfer:args:resolve:reject:)
    public func shieldedTokenTransfer(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenTransferInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.shieldedTokenTransfer(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                recipientRaw43: input.recipient,
                amount: input.amount)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTokenTransferWithWaitResult:args:resolve:reject:)
    public func shieldedTokenTransferWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenTransferInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await DashSdkCalls.entry(input.manager).manager.shieldedTokenTransferWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                recipientRaw43: input.recipient,
                amount: input.amount)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedTokenUnshield` and its `...WithWaitResult` sibling.
    private static func shieldedTokenUnshieldInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, contract: Data, position: UInt16, recipient: Data,
        amount: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            recipient: try given.id("recipientIdentityId"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldedTokenUnshield:args:resolve:reject:)
    public func shieldedTokenUnshield(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenUnshieldInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.shieldedTokenUnshield(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                recipientIdentityId: input.recipient,
                amount: input.amount)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTokenUnshieldWithWaitResult:args:resolve:reject:)
    public func shieldedTokenUnshieldWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenUnshieldInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let evidence = try await DashSdkCalls.entry(input.manager).manager.shieldedTokenUnshieldWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                recipientIdentityId: input.recipient,
                amount: input.amount)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    @objc(shieldedTokenPurchaseAvailability:contractId:tokenPosition:resolve:reject:)
    public func shieldedTokenPurchaseAvailability(
        _ managerId: Any?, contractId: Any?, tokenPosition: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             contract: try DashSdkCalls.id(contractId, "contractId"),
             position: try DashSdkShieldedArguments.uint16(tokenPosition, "tokenPosition"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let availability = try await DashSdkCalls.entry(input.manager).manager.shieldedTokenPurchaseAvailability(
                contractId: input.contract, tokenPosition: input.position)
            return DashSdkShieldedMarshal.purchaseAvailability(availability)
        }
    }

    /// The arguments of `shieldedTokenPurchaseFromPool` and its `...WithWaitResult` sibling.
    private static func shieldedTokenPurchaseFromPoolInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, contract: Data, position: UInt16, count: UInt64, price: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            count: try given.uint64("tokenCount"),
            price: try given.uint64("totalAgreedPrice"))
    }

    @objc(shieldedTokenPurchaseFromPool:args:resolve:reject:)
    public func shieldedTokenPurchaseFromPool(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenPurchaseFromPoolInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            try await DashSdkCalls.entry(input.manager).manager.shieldedTokenPurchaseFromPool(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                contractId: input.contract,
                tokenPosition: input.position,
                tokenCount: input.count,
                totalAgreedPrice: input.price)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTokenPurchaseFromPoolWithWaitResult:args:resolve:reject:)
    public func shieldedTokenPurchaseFromPoolWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenPurchaseFromPoolInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let manager = try DashSdkCalls.entry(input.manager).manager
            let evidence = try await manager.shieldedTokenPurchaseFromPoolWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                contractId: input.contract,
                tokenPosition: input.position,
                tokenCount: input.count,
                totalAgreedPrice: input.price)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedTokenTransferFromIdentity` and its `...WithWaitResult` sibling.
    private static func shieldedTokenTransferFromIdentityInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, identity: Data, contract: Data, position: UInt16,
        recipient: Data, amount: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            identity: try given.id("identityId"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            recipient: try given.shieldedAddress("recipient"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldedTokenTransferFromIdentity:args:resolve:reject:)
    public func shieldedTokenTransferFromIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenTransferFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            try await entry.manager.shieldedTokenTransferFromIdentity(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                recipientRaw43: input.recipient,
                amount: input.amount,
                identitySigner: identitySigner)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTokenTransferFromIdentityWithWaitResult:args:resolve:reject:)
    public func shieldedTokenTransferFromIdentityWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenTransferFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let evidence = try await entry.manager.shieldedTokenTransferFromIdentityWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                recipientRaw43: input.recipient,
                amount: input.amount,
                identitySigner: identitySigner)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedTokenUnshieldFromIdentity` and its `...WithWaitResult` sibling.
    private static func shieldedTokenUnshieldFromIdentityInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, identity: Data, contract: Data, position: UInt16,
        recipient: Data, amount: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            identity: try given.id("identityId"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            recipient: try given.id("recipientIdentityId"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldedTokenUnshieldFromIdentity:args:resolve:reject:)
    public func shieldedTokenUnshieldFromIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenUnshieldFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            try await entry.manager.shieldedTokenUnshieldFromIdentity(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                recipientIdentityId: input.recipient,
                amount: input.amount,
                identitySigner: identitySigner)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTokenUnshieldFromIdentityWithWaitResult:args:resolve:reject:)
    public func shieldedTokenUnshieldFromIdentityWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenUnshieldFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let evidence = try await entry.manager.shieldedTokenUnshieldFromIdentityWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                recipientIdentityId: input.recipient,
                amount: input.amount,
                identitySigner: identitySigner)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedTokenBurnFromPoolFromIdentity` and its `...WithWaitResult` sibling.
    private static func shieldedTokenBurnFromPoolFromIdentityInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, account: UInt32, identity: Data, contract: Data, position: UInt16, amount: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            account: try given.number("account"),
            identity: try given.id("identityId"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldedTokenBurnFromPoolFromIdentity:args:resolve:reject:)
    public func shieldedTokenBurnFromPoolFromIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenBurnFromPoolFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            try await entry.manager.shieldedTokenBurnFromPoolFromIdentity(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                amount: input.amount,
                identitySigner: identitySigner)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTokenBurnFromPoolFromIdentityWithWaitResult:args:resolve:reject:)
    public func shieldedTokenBurnFromPoolFromIdentityWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenBurnFromPoolFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let evidence = try await entry.manager.shieldedTokenBurnFromPoolFromIdentityWithWaitResult(
                walletId: input.wallet,
                resolver: MnemonicResolver(),
                account: input.account,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                amount: input.amount,
                identitySigner: identitySigner)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedTokenShieldFromIdentity` and its `...WithWaitResult` sibling.
    private static func shieldedTokenShieldFromIdentityInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, shieldedAccount: UInt32, identity: Data, contract: Data,
        position: UInt16, amount: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            shieldedAccount: try given.number("shieldedAccount"),
            identity: try given.id("identityId"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            amount: try given.uint64("amount"))
    }

    @objc(shieldedTokenShieldFromIdentity:args:resolve:reject:)
    public func shieldedTokenShieldFromIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenShieldFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let balance = try await entry.manager.shieldedTokenShieldFromIdentity(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                amount: input.amount,
                identitySigner: identitySigner)
            return DashSdkMarshal.decimal(balance)
        }
    }

    /// Resolves with `{ value, evidence }`: `value` is the token balance the
    /// plain form resolves with.
    @objc(shieldedTokenShieldFromIdentityWithWaitResult:args:resolve:reject:)
    public func shieldedTokenShieldFromIdentityWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenShieldFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let written = try await entry.manager.shieldedTokenShieldFromIdentityWithWaitResult(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                amount: input.amount,
                identitySigner: identitySigner)
            return DashSdkBatchMarshal.walletWriteResult(
                value: DashSdkMarshal.decimal(written.value), evidence: written.evidence)
        }
    }

    /// The arguments of `shieldedTokenPurchaseToPoolFromIdentity` and its `...WithWaitResult` sibling.
    private static func shieldedTokenPurchaseToPoolFromIdentityInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, shieldedAccount: UInt32, identity: Data, contract: Data,
        position: UInt16, count: UInt64, price: UInt64
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            shieldedAccount: try given.number("shieldedAccount"),
            identity: try given.id("identityId"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            count: try given.uint64("tokenCount"),
            price: try given.uint64("totalAgreedPrice"))
    }

    @objc(shieldedTokenPurchaseToPoolFromIdentity:args:resolve:reject:)
    public func shieldedTokenPurchaseToPoolFromIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenPurchaseToPoolFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            try await entry.manager.shieldedTokenPurchaseToPoolFromIdentity(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                tokenCount: input.count,
                totalAgreedPrice: input.price,
                identitySigner: identitySigner)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTokenPurchaseToPoolFromIdentityWithWaitResult:args:resolve:reject:)
    public func shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenPurchaseToPoolFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let evidence = try await entry.manager.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                tokenCount: input.count,
                totalAgreedPrice: input.price,
                identitySigner: identitySigner)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }

    /// The arguments of `shieldedTokenMintToPoolFromIdentity` and its `...WithWaitResult` sibling.
    private static func shieldedTokenMintToPoolFromIdentityInput(_ managerId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, shieldedAccount: UInt32, identity: Data, contract: Data,
        position: UInt16, amount: UInt64, note: String?
    ) {
        let (manager, given) = try Self.managerAndArgs(managerId, args)
        return (
            manager: manager,
            wallet: try given.id("walletId"),
            shieldedAccount: try given.number("shieldedAccount"),
            identity: try given.id("identityId"),
            contract: try given.id("contractId"),
            position: try given.uint16("tokenPosition"),
            amount: try given.uint64("amount"),
            note: try given.optionalString("publicNote"))
    }

    @objc(shieldedTokenMintToPoolFromIdentity:args:resolve:reject:)
    public func shieldedTokenMintToPoolFromIdentity(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenMintToPoolFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            try await entry.manager.shieldedTokenMintToPoolFromIdentity(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                amount: input.amount,
                publicNote: input.note,
                identitySigner: identitySigner)
            return nil
        }
    }

    /// Resolves with the evidence alone: the plain form returns nothing.
    @objc(shieldedTokenMintToPoolFromIdentityWithWaitResult:args:resolve:reject:)
    public func shieldedTokenMintToPoolFromIdentityWithWaitResult(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.shieldedTokenMintToPoolFromIdentityInput(managerId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let entry = try DashSdkCalls.entry(input.manager)
            let identitySigner = Self.identitySigner(entry)
            defer { withExtendedLifetime(identitySigner) {} }
            let evidence = try await entry.manager.shieldedTokenMintToPoolFromIdentityWithWaitResult(
                walletId: input.wallet,
                shieldedAccount: input.shieldedAccount,
                identityId: input.identity,
                dataContractId: input.contract,
                tokenContractPosition: input.position,
                amount: input.amount,
                publicNote: input.note,
                identitySigner: identitySigner)
            return DashSdkBatchMarshal.walletWriteEvidence(evidence)
        }
    }
}
