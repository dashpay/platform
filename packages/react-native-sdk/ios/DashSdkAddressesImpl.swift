import Foundation
import SwiftData

/// The Swift half of the React Native module `DashSdkAddresses` (the
/// Platform address area), for its Objective-C++ class only
/// (`ios/DashSdkAddresses.mm`); hosts call the Swift SDK directly.
///
/// Each method follows `DashSdkCalls`: it reads every argument of its method
/// of `src/NativeDashSdkAddresses.ts` first (`DashSdkAddressesArguments`),
/// then makes one SDK call on the main actor and converts the result
/// (`DashSdkAddressesMarshal`). The Platform address calls are made on the
/// wallet's `ManagedPlatformAddressWallet`
/// (`ManagedPlatformWallet.platformAddressWallet()`), signing with
/// `KeychainSigner(modelContainer:network:)` of the manager entry. Rust signs
/// for the post-quantum addresses itself, reading the mnemonic from the
/// default `WalletStorage` only when it may spend from one. The
/// address queries of `SDK.addresses` that block inside Rust without an
/// async wrapper of their own run on a detached task, off the main actor.
@objc(DashSdkAddressesImpl)
public final class DashSdkAddressesImpl: NSObject, Sendable {
    private typealias Args = DashSdkAddressesArguments
    private typealias Out = DashSdkAddressesMarshal

    /// The searches for post-quantum addresses in flight, which JavaScript
    /// can stop.
    private let discoveries = DashSdkPostQuantumDiscoveries()

    @objc public override init() {
        super.init()
    }

    /// The module is going away: its searches for post-quantum addresses are
    /// stopped. Every other call ends with its promise.
    @objc public func invalidate() {
        discoveries.invalidate()
    }

    /// The address wallet of the loaded wallet `walletId` of manager `managerId`.
    @MainActor
    private static func addressWallet(_ managerId: String, _ walletId: Data) throws -> ManagedPlatformAddressWallet {
        try DashSdkCalls.wallet(try DashSdkCalls.entry(managerId), walletId).platformAddressWallet()
    }

    /// The signer of the manager's platform-address inputs.
    @MainActor
    private static func signer(_ managerId: String) throws -> KeychainSigner {
        let entry = try DashSdkCalls.entry(managerId)
        return KeychainSigner(modelContainer: entry.modelContainer, network: entry.network)
    }

    // MARK: - The wallet's Platform addresses

    /// The wallet's `PersistentPlatformAddress` rows, read from the manager's
    /// SwiftData container through the model's public members, in the order
    /// the store gives them.
    @objc(platformAddresses:walletId:resolve:reject:)
    public func platformAddresses(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let walletBytes = input.wallet
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentPlatformAddress>(
                predicate: #Predicate { $0.walletId == walletBytes }))
            return rows.map(Out.platformAddressRow)
        }
    }

    @objc(platformAddressBalances:walletId:resolve:reject:)
    public func platformAddressBalances(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try Self.addressWallet(input.manager, input.wallet).addressesWithBalances().map(Out.addressBalance)
        }
    }

    @objc(platformAddressTotalCredits:walletId:resolve:reject:)
    public func platformAddressTotalCredits(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.decimal(try Self.addressWallet(input.manager, input.wallet).totalCredits())
        }
    }

    /// `minInputAmount()` and `minOutputAmount()`, the two reads the Kotlin
    /// SDK folds into `minAmounts()`.
    @objc(platformAddressMinAmounts:walletId:resolve:reject:)
    public func platformAddressMinAmounts(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            return [
                "minInput": DashSdkMarshal.decimal(try wallet.minInputAmount()),
                "minOutput": DashSdkMarshal.decimal(try wallet.minOutputAmount()),
            ]
        }
    }

    @objc(platformAddressBalanceHistory:walletId:includeCompacted:minProvedHeight:resolve:reject:)
    public func platformAddressBalanceHistory(
        _ managerId: Any?, walletId: Any?, includeCompacted: Any?, minProvedHeight: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                includeCompacted: try Args.boolean(includeCompacted, "includeCompacted"),
                minProvedHeight: try Args.uint64(minProvedHeight, "minProvedHeight"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let history = try await Self.addressWallet(input.manager, input.wallet).balanceHistory(
                includeCompacted: input.includeCompacted, minProvedHeight: input.minProvedHeight)
            return Out.balanceHistory(history)
        }
    }

    // MARK: - Transfers between Platform addresses

    /// Pays P2PKH addresses only, which no network with post-quantum
    /// addresses credits, so there are none to spend from.
    @objc(transferPlatformCredits:walletId:accountIndex:outputs:resolve:reject:)
    public func transferPlatformCredits(
        _ managerId: Any?, walletId: Any?, accountIndex: Any?, outputs: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try DashSdkArguments.number(accountIndex, "accountIndex"),
                outputs: try Args.creditOutputs(outputs, "outputs"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let updated = try await wallet.transfer(
                accountIndex: input.account, outputs: input.outputs, signer: signer)
            return Out.updatedBalances(updated)
        }
    }

    @objc(transferPlatformCreditsToDestinations:walletId:accountIndex:destinations:resolve:reject:)
    public func transferPlatformCreditsToDestinations(
        _ managerId: Any?, walletId: Any?, accountIndex: Any?, destinations: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try DashSdkArguments.number(accountIndex, "accountIndex"),
                destinations: try Args.destinationCredits(destinations, "destinations"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let updated = try await wallet.transferWithP2pqkh(
                accountIndex: input.account, destinations: input.destinations, signer: signer)
            return Out.updatedBalances(updated)
        }
    }

    // MARK: - Withdrawals to Core

    @objc(defaultWithdrawalCoreFeePerByte:reject:)
    public func defaultWithdrawalCoreFeePerByte(
        _ resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        DashSdkCalls.run(resolve, reject) {
            NSNumber(value: WithdrawalFees.defaultCoreFeePerByte)
        }
    }

    @objc(withdrawalPayout:amountCredits:coreFeePerByte:resolve:reject:)
    public func withdrawalPayout(
        _ managerId: Any?, amountCredits: Any?, coreFeePerByte: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             amount: try Args.uint64(amountCredits, "amountCredits"),
             fee: try DashSdkArguments.optionalNumber(coreFeePerByte, "coreFeePerByte"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let payout = try DashSdkCalls.entry(input.manager).manager.withdrawalPayout(
                ofAmount: input.amount,
                coreFeePerByte: input.fee ?? WithdrawalFees.defaultCoreFeePerByte)
            return [
                "coreFee": DashSdkMarshal.decimal(payout.coreFee),
                "payout": DashSdkMarshal.decimal(payout.payout),
                "minimum": DashSdkMarshal.decimal(payout.minimum),
            ]
        }
    }

    @objc(nextCoreReceiveAddress:walletId:accountIndex:resolve:reject:)
    public func nextCoreReceiveAddress(
        _ managerId: Any?, walletId: Any?, accountIndex: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try DashSdkArguments.number(accountIndex, "accountIndex"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try DashSdkCalls.wallet(try DashSdkCalls.entry(input.manager), input.wallet)
            return try wallet.coreWallet().nextReceiveAddress(accountIndex: input.account)
        }
    }

    @objc(preflightPlatformWithdrawal:walletId:accountIndex:coreFeePerByte:resolve:reject:)
    public func preflightPlatformWithdrawal(
        _ managerId: Any?, walletId: Any?, accountIndex: Any?, coreFeePerByte: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try DashSdkArguments.number(accountIndex, "accountIndex"),
                fee: try DashSdkArguments.number(coreFeePerByte, "coreFeePerByte"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let preflight = try await Self.addressWallet(input.manager, input.wallet).preflightWithdrawalWithP2pqkh(
                accountIndex: input.account, coreFeePerByte: input.fee, signer: signer)
            return Out.preflight(preflight)
        }
    }

    @objc(preflightPlatformWithdrawalAmount:walletId:accountIndex:amount:coreFeePerByte:resolve:reject:)
    public func preflightPlatformWithdrawalAmount(
        _ managerId: Any?, walletId: Any?, accountIndex: Any?, amount: Any?, coreFeePerByte: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try DashSdkArguments.number(accountIndex, "accountIndex"),
                amount: try Args.uint64(amount, "amount"),
                fee: try DashSdkArguments.number(coreFeePerByte, "coreFeePerByte"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let preflight = try await Self.addressWallet(input.manager, input.wallet).preflightWithdrawalWithP2pqkh(
                accountIndex: input.account, amountCredits: input.amount, coreFeePerByte: input.fee,
                signer: signer)
            return Out.preflight(preflight)
        }
    }

    /// Not available: the Swift SDK has no separate reason call; its
    /// preflight result carries the reason. The arguments are still read
    /// first, as on Android.
    @objc(preflightPlatformWithdrawalReason:walletId:accountIndex:coreFeePerByte:resolve:reject:)
    public func preflightPlatformWithdrawalReason(
        _ managerId: Any?, walletId: Any?, accountIndex: Any?, coreFeePerByte: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard DashSdkCalls.read(reject, {
            (ids: try DashSdkCalls.managerAndWallet(managerId, walletId),
             account: try DashSdkArguments.number(accountIndex, "accountIndex"),
             fee: try DashSdkArguments.number(coreFeePerByte, "coreFeePerByte"))
        }) != nil else { return }
        DashSdkCalls.run(resolve, reject) {
            throw DashSdkCalls.unavailableOnIOS("preflightPlatformWithdrawalReason", "preflightWithdrawalReason")
        }
    }

    @objc(withdrawPlatformCredits:walletId:accountIndex:coreAddress:coreFeePerByte:resolve:reject:)
    public func withdrawPlatformCredits(
        _ managerId: Any?, walletId: Any?, accountIndex: Any?, coreAddress: Any?, coreFeePerByte: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try DashSdkArguments.number(accountIndex, "accountIndex"),
                address: try DashSdkArguments.string(coreAddress, "coreAddress"),
                fee: try DashSdkArguments.number(coreFeePerByte, "coreFeePerByte"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let updated = try await wallet.withdrawWithP2pqkh(
                accountIndex: input.account, coreAddress: input.address, coreFeePerByte: input.fee,
                signer: signer)
            return Out.updatedBalances(updated)
        }
    }

    @objc(withdrawPlatformCreditsAmount:walletId:args:resolve:reject:)
    public func withdrawPlatformCreditsAmount(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try given.number("accountIndex"),
                address: try given.string("coreAddress"),
                amount: try given.uint64("amount"),
                fee: try given.number("coreFeePerByte"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let updated = try await wallet.withdrawWithP2pqkh(
                accountIndex: input.account, coreAddress: input.address, amountCredits: input.amount,
                coreFeePerByte: input.fee, signer: signer)
            return Out.updatedBalances(updated)
        }
    }

    // MARK: - Funding from a Core asset lock

    @objc(fundPlatformAddressesFromAssetLock:walletId:args:resolve:reject:)
    public func fundPlatformAddressesFromAssetLock(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                amount: try given.uint64("amountDuffs"),
                funding: try given.number("fundingAccountIndex"),
                platform: try given.number("platformAccountIndex"),
                recipients: try Args.fundingRecipients(args, "args", "recipients"),
                maxFee: try given.optionalString("maxFeeDuffs").map {
                    try DashSdkArguments.uint64($0, "args.maxFeeDuffs")
                })
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let updated = try await wallet.fundFromAssetLock(
                amountDuffs: input.amount, fundingAccountIndex: input.funding, platformAccountIndex: input.platform,
                recipients: input.recipients, signer: signer, maxFeeDuffs: input.maxFee)
            return Out.updatedBalances(updated)
        }
    }

    /// The arguments of `fundPlatformAddressesFromAssetLockToDestinations` and
    /// its `...WithWaitResult` sibling.
    private static func fundToDestinationsInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, amount: UInt64, funding: UInt32, platform: UInt32,
        destinations: [PlatformAddressDestinationFunding], maxFee: UInt64?
    ) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: ids.manager, wallet: ids.wallet,
            amount: try given.uint64("amountDuffs"),
            funding: try given.number("fundingAccountIndex"),
            platform: try given.number("platformAccountIndex"),
            destinations: try Args.destinationFundings(args, "args", "destinations"),
            maxFee: try given.optionalString("maxFeeDuffs").map {
                try DashSdkArguments.uint64($0, "args.maxFeeDuffs")
            })
    }

    @objc(fundPlatformAddressesFromAssetLockToDestinations:walletId:args:resolve:reject:)
    public func fundPlatformAddressesFromAssetLockToDestinations(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.fundToDestinationsInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let updated = try await wallet.fundFromAssetLock(
                amountDuffs: input.amount, fundingAccountIndex: input.funding, platformAccountIndex: input.platform,
                destinations: input.destinations, signer: signer, maxFeeDuffs: input.maxFee)
            return Out.updatedBalances(updated)
        }
    }

    @objc(fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult:walletId:args:resolve:reject:)
    public func fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.fundToDestinationsInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.fundFromAssetLockWithWaitResult(
                amountDuffs: input.amount, fundingAccountIndex: input.funding, platformAccountIndex: input.platform,
                destinations: input.destinations, signer: signer, maxFeeDuffs: input.maxFee)
            return DashSdkBatchMarshal.walletWriteResult(
                value: Out.updatedBalances(written.value), evidence: written.evidence)
        }
    }

    @objc(resumeFundPlatformAddressesFromAssetLock:walletId:args:resolve:reject:)
    public func resumeFundPlatformAddressesFromAssetLock(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: ids.manager, wallet: ids.wallet,
                txid: try given.txid("outPointTxid"),
                vout: try given.number("outPointVout"),
                platform: try given.number("platformAccountIndex"),
                recipients: try Args.fundingRecipients(args, "args", "recipients"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let updated = try await wallet.resumeFundFromAssetLock(
                outPointTxid: input.txid, outPointVout: input.vout, platformAccountIndex: input.platform,
                recipients: input.recipients, signer: signer)
            return Out.updatedBalances(updated)
        }
    }

    /// The arguments of `resumeFundPlatformAddressesFromAssetLockToDestinations`
    /// and its `...WithWaitResult` sibling.
    private static func resumeToDestinationsInput(_ managerId: Any?, _ walletId: Any?, _ args: Any?) throws -> (
        manager: String, wallet: Data, txid: Data, vout: UInt32, platform: UInt32,
        destinations: [PlatformAddressDestinationFunding]
    ) {
        let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
        let given = try DashSdkArguments.object(args, "args")
        return (
            manager: ids.manager, wallet: ids.wallet,
            txid: try given.txid("outPointTxid"),
            vout: try given.number("outPointVout"),
            platform: try given.number("platformAccountIndex"),
            destinations: try Args.destinationFundings(args, "args", "destinations"))
    }

    @objc(resumeFundPlatformAddressesFromAssetLockToDestinations:walletId:args:resolve:reject:)
    public func resumeFundPlatformAddressesFromAssetLockToDestinations(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.resumeToDestinationsInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let updated = try await wallet.resumeFundFromAssetLock(
                outPointTxid: input.txid, outPointVout: input.vout, platformAccountIndex: input.platform,
                destinations: input.destinations, signer: signer)
            return Out.updatedBalances(updated)
        }
    }

    @objc(resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult:walletId:args:resolve:reject:)
    public func resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
        _ managerId: Any?, walletId: Any?, args: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            try Self.resumeToDestinationsInput(managerId, walletId, args)
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let signer = try Self.signer(input.manager)
            defer { withExtendedLifetime(signer) {} }
            let written = try await wallet.resumeFundFromAssetLockWithWaitResult(
                outPointTxid: input.txid, outPointVout: input.vout, platformAccountIndex: input.platform,
                destinations: input.destinations, signer: signer)
            return DashSdkBatchMarshal.walletWriteResult(
                value: Out.updatedBalances(written.value), evidence: written.evidence)
        }
    }

    /// The wallet's `PersistentAssetLock` rows, read from the manager's
    /// SwiftData container through the model's public members, in the order
    /// the store gives them, every funding type.
    @objc(walletAssetLocks:walletId:resolve:reject:)
    public func walletAssetLocks(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            let walletBytes = input.wallet
            let context = ModelContext(try DashSdkCalls.entry(input.manager).modelContainer)
            let rows = try context.fetch(FetchDescriptor<PersistentAssetLock>(
                predicate: #Predicate { $0.walletId == walletBytes }))
            return rows.map(Out.assetLockRow)
        }
    }

    // MARK: - Post-quantum (P2PQKH) addresses

    @objc(postQuantumAddresses:walletId:resolve:reject:)
    public func postQuantumAddresses(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try Self.addressWallet(input.manager, input.wallet).p2pqkhAddresses().map(Out.postQuantumRecord)
        }
    }

    @objc(postQuantumBalance:walletId:resolve:reject:)
    public func postQuantumBalance(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            Out.postQuantumBalance(try Self.addressWallet(input.manager, input.wallet).p2pqkhBalance())
        }
    }

    @objc(postQuantumAddressesAwaitingStorage:walletId:resolve:reject:)
    public func postQuantumAddressesAwaitingStorage(
        _ managerId: Any?, walletId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, { try DashSdkCalls.managerAndWallet(managerId, walletId) }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            try Self.addressWallet(input.manager, input.wallet).p2pqkhAddressesAwaitingStorage()
                .map(Out.postQuantumAddress)
        }
    }

    /// An omitted option is left out of the Swift SDK call, so the SDK's own
    /// default parameter applies; the glue names no default.
    @objc(postQuantumReceiveAddress:walletId:options:resolve:reject:)
    public func postQuantumReceiveAddress(
        _ managerId: Any?, walletId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(options, "options")
            return (
                manager: ids.manager, wallet: ids.wallet,
                account: try given.optionalNumber("accountIndex"),
                keyType: try Args.optionalByte(given, "keyType"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let address: ManagedPlatformAddressWallet.P2pqkhAddress
            switch (input.account, input.keyType) {
            case let (account?, keyType?):
                address = try await wallet.p2pqkhReceiveAddress(accountIndex: account, keyType: keyType)
            case let (account?, nil):
                address = try await wallet.p2pqkhReceiveAddress(accountIndex: account)
            case let (nil, keyType?):
                address = try await wallet.p2pqkhReceiveAddress(keyType: keyType)
            case (nil, nil):
                address = try await wallet.p2pqkhReceiveAddress()
            }
            return Out.postQuantumAddress(address)
        }
    }

    @objc(postQuantumAddressesToDerive:walletId:options:resolve:reject:)
    public func postQuantumAddressesToDerive(
        _ managerId: Any?, walletId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(options, "options")
            return (manager: ids.manager, wallet: ids.wallet, keyType: try Args.optionalByte(given, "keyType"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let count: UInt64
            if let keyType = input.keyType {
                count = try await wallet.p2pqkhAddressesToDerive(keyType: keyType)
            } else {
                count = try await wallet.p2pqkhAddressesToDerive()
            }
            return DashSdkMarshal.decimal(count)
        }
    }

    /// An omitted key type is left out of the Swift SDK call, as above.
    @objc(derivePostQuantumAddresses:walletId:options:resolve:reject:)
    public func derivePostQuantumAddresses(
        _ managerId: Any?, walletId: Any?, options: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(options, "options")
            return (manager: ids.manager, wallet: ids.wallet, keyType: try Args.optionalByte(given, "keyType"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let wallet = try Self.addressWallet(input.manager, input.wallet)
            let records: [ManagedPlatformAddressWallet.P2pqkhAddressRecord]
            if let keyType = input.keyType {
                records = try await wallet.deriveP2pqkhAddresses(keyType: keyType)
            } else {
                records = try await wallet.deriveP2pqkhAddresses()
            }
            return records.map(Out.postQuantumRecord)
        }
    }

    @objc(refreshPostQuantumAddresses:walletId:addresses:resolve:reject:)
    public func refreshPostQuantumAddresses(
        _ managerId: Any?, walletId: Any?, addresses: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            return (
                manager: ids.manager, wallet: ids.wallet,
                addresses: try Args.postQuantumAddresses(addresses, "addresses"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let records = try await Self.addressWallet(input.manager, input.wallet)
                .refreshP2pqkhAddresses(input.addresses)
            return records.map(Out.postQuantumRecord)
        }
    }

    /// `PlatformWalletManager.discoverP2pqkhAddresses(walletId:keyType:stop:)`.
    /// An omitted key type is left out of the Swift SDK call, as above. The
    /// stop is registered here, as the module takes the call, so that
    /// `stopPostQuantumDiscovery` cannot come too early.
    @objc(discoverPostQuantumAddresses:walletId:options:searchId:resolve:reject:)
    public func discoverPostQuantumAddresses(
        _ managerId: Any?, walletId: Any?, options: Any?, searchId: Any?,
        resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let ids = try DashSdkCalls.managerAndWallet(managerId, walletId)
            let given = try DashSdkArguments.object(options, "options")
            return (
                manager: ids.manager, wallet: ids.wallet, keyType: try Args.optionalByte(given, "keyType"),
                search: try DashSdkArguments.string(searchId, "searchId"))
        }) else { return }
        let discoveries = self.discoveries
        let stop = discoveries.begin(input.search)
        DashSdkCalls.run(resolve, reject) {
            defer { discoveries.end(input.search) }
            let manager = try DashSdkCalls.entry(input.manager).manager
            let discovery: P2pqkhDiscovery
            if let keyType = input.keyType {
                discovery = try await manager.discoverP2pqkhAddresses(
                    walletId: input.wallet, keyType: keyType, stop: stop)
            } else {
                discovery = try await manager.discoverP2pqkhAddresses(walletId: input.wallet, stop: stop)
            }
            return Out.postQuantumDiscovery(discovery)
        }
    }

    /// `P2pqkhDiscoveryStop.stop()`. A method without a promise, so an id that
    /// is not a string, or names no running search, is ignored.
    @objc(stopPostQuantumDiscovery:)
    public func stopPostQuantumDiscovery(_ searchId: Any?) {
        guard let id = searchId as? String else { return }
        discoveries.stop(id)
    }

    // MARK: - Address queries

    @objc(platformAddressStorageBytes:resolve:reject:)
    public func platformAddressStorageBytes(
        _ bech32m: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let text = DashSdkCalls.read(reject, { try DashSdkArguments.string(bech32m, "bech32m") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            DashSdkMarshal.hex(try PlatformAddressText.storageBytes(fromBech32m: text))
        }
    }

    @objc(getAddressInfo:address:resolve:reject:)
    public func getAddressInfo(
        _ managerId: Any?, address: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             address: try Args.bytes(address, "address"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let addresses = try DashSdkCalls.entry(input.manager).sdk.addresses
            let info = try await addresses.getInfo(addressBytes: input.address)
            return DashSdkMarshal.orNull(info.map(Out.addressInfo))
        }
    }

    /// The Swift SDK keys the result by address, so the entries come in no
    /// given order.
    @objc(getAddressInfos:addresses:resolve:reject:)
    public func getAddressInfos(
        _ managerId: Any?, addresses: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             addresses: try Args.byteStrings(addresses, "addresses"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let queries = try DashSdkCalls.entry(input.manager).sdk.addresses
            let result = try await queries.getInfos(addressesBytesList: input.addresses)
            return result.infos.values.map(Out.addressInfoEntry)
        }
    }

    @objc(getAddressPublicKeys:addresses:resolve:reject:)
    public func getAddressPublicKeys(
        _ managerId: Any?, addresses: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             addresses: try Args.byteStrings(addresses, "addresses"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let queries = try DashSdkCalls.entry(input.manager).sdk.addresses
            return try await queries.getPublicKeys(addressesBytesList: input.addresses).map(Out.publicKeyEntry)
        }
    }

    // MARK: - Address sync queries

    /// Runs one of `SDK.addresses`' synchronous queries, which wait on the
    /// network inside Rust, on a detached task so the main actor is not held.
    @MainActor
    private static func query<T: Sendable>(
        _ managerId: String, _ body: @escaping @Sendable (Addresses) throws -> T
    ) async throws -> T {
        let addresses = try DashSdkCalls.entry(managerId).sdk.addresses
        return try await Task.detached(priority: .userInitiated) { try body(addresses) }.value
    }

    @objc(getAddressTrunkState:resolve:reject:)
    public func getAddressTrunkState(
        _ managerId: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let manager = DashSdkCalls.read(reject, { try DashSdkArguments.string(managerId, "managerId") }) else {
            return
        }
        DashSdkCalls.run(resolve, reject) {
            Out.trunkState(try await Self.query(manager) { try $0.getTrunkState() })
        }
    }

    @objc(getAddressBranchState:args:resolve:reject:)
    public func getAddressBranchState(
        _ managerId: Any?, args: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            let given = try DashSdkArguments.object(args, "args")
            return (
                manager: try DashSdkArguments.string(managerId, "managerId"),
                key: try Args.anyBytes(given, "key"),
                depth: try given.number("depth"),
                expectedHash: try Args.hash(given, "expectedHash", length: Args.hash32Length),
                checkpointHeight: try given.uint64("checkpointHeight"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let state = try await Self.query(input.manager) {
                try $0.getBranchState(
                    key: input.key, depth: input.depth, expectedHash: input.expectedHash,
                    checkpointHeight: input.checkpointHeight)
            }
            return Out.branchState(state)
        }
    }

    @objc(addressBranchQueryDepth:estimatedCount:resolve:reject:)
    public func addressBranchQueryDepth(
        _ managerId: Any?, estimatedCount: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             count: try Args.uint64(estimatedCount, "estimatedCount"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            let addresses = try DashSdkCalls.entry(input.manager).sdk.addresses
            return NSNumber(value: try addresses.branchQueryDepth(estimatedCount: input.count))
        }
    }

    @objc(getRecentAddressBalanceChanges:startHeight:resolve:reject:)
    public func getRecentAddressBalanceChanges(
        _ managerId: Any?, startHeight: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             height: try Args.uint64(startHeight, "startHeight"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            Out.recentChanges(try await Self.query(input.manager) {
                try $0.getRecentBalanceChanges(startHeight: input.height)
            })
        }
    }

    @objc(getCompactedAddressBalanceChanges:startBlockHeight:resolve:reject:)
    public func getCompactedAddressBalanceChanges(
        _ managerId: Any?, startBlockHeight: Any?, resolve: @escaping DashSdkResolve, reject: @escaping DashSdkReject
    ) {
        guard let input = DashSdkCalls.read(reject, {
            (manager: try DashSdkArguments.string(managerId, "managerId"),
             height: try Args.uint64(startBlockHeight, "startBlockHeight"))
        }) else { return }
        DashSdkCalls.run(resolve, reject) {
            Out.compactedChanges(try await Self.query(input.manager) {
                try $0.getCompactedBalanceChanges(startBlockHeight: input.height)
            })
        }
    }
}
