package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.queries.PlatformAddressText
import org.dashfoundation.dashsdk.queries.addressSync
import org.dashfoundation.dashsdk.wallet.WithdrawalFees
import org.dashfoundation.dashsdk.wallet.platformAddressBalanceHistory

/**
 * The Platform address area's module, `DashSdkAddresses`: the codegen spec of
 * `src/NativeDashSdkAddresses.ts` over the Kotlin SDK.
 *
 * Each method reads every argument first ([AddressesArgs], [Args],
 * [Marshal]), then makes one Kotlin SDK call and converts its result
 * ([AddressesResults]). The Platform address calls are on the wallet's
 * `ManagedPlatformWallet`, signing with the manager's `signerHandle` (and
 * `mnemonicResolverHandle` for an asset lock). A call whose feature only the
 * Swift SDK has still reads its arguments, then rejects with a `bridge`
 * error ([Unavailable]).
 */
class DashSdkAddressesModule(reactContext: ReactApplicationContext) : NativeDashSdkAddressesSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    private fun unavailable(call: String, sdkCall: String): Nothing =
        throw BridgeException(Unavailable.onAndroid(call, sdkCall))

    // ── The wallet's Platform addresses ────────────────────────────────

    /** The wallet's rows of `DashDatabase.platformAddressDao().observeByWallet(walletId)`, their current value. */
    override fun platformAddresses(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        val rows = entry.database.platformAddressDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map(AddressesResults::platformAddressRow))
    }

    /** `ManagedPlatformWallet.addressesWithBalances()`: the addresses holding credits. */
    override fun platformAddressBalances(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        array(wallet(managerId, walletId).addressesWithBalances().map(AddressesResults::addressBalance))
    }

    /** Not available: the Kotlin SDK has no total of the wallet's Platform credits. */
    override fun platformAddressTotalCredits(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
        unavailable("platformAddressTotalCredits", "ManagedPlatformWallet.totalCredits")
    }

    /** `ManagedPlatformWallet.minAmounts()`. */
    override fun platformAddressMinAmounts(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        map(AddressesResults.minAmounts(wallet(managerId, walletId).minAmounts()))
    }

    /** `ManagedPlatformWallet.platformAddressBalanceHistory(includeCompacted, minProvedHeight)`. */
    override fun platformAddressBalanceHistory(
        managerId: String?,
        walletId: String?,
        includeCompacted: Boolean?,
        minProvedHeight: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val compacted = AddressesArgs.boolean(includeCompacted, "includeCompacted")
        val height = Marshal.long(Marshal.present(minProvedHeight, "minProvedHeight"), "minProvedHeight")
        val history = wallet(managerId, walletId).platformAddressBalanceHistory(compacted, height)
        map(AddressesResults.balanceHistory(history))
    }

    // ── Transfers between Platform addresses ───────────────────────────

    /** `ManagedPlatformWallet.transferCredits(outputs, signerHandle, accountIndex)`. */
    override fun transferPlatformCredits(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        outputs: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        val rows = AddressesArgs.creditOutputs(outputs, "outputs")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        array(AddressesResults.updatedBalances(wallet.transferCredits(rows, entry.manager.signerHandle, account)))
    }

    /** `ManagedPlatformWallet.transferCreditsToDestinations(destinations, signerHandle, accountIndex)`. */
    override fun transferPlatformCreditsToDestinations(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        destinations: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        val rows = AddressesArgs.destinationCredits(destinations, "destinations")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val updated = wallet.transferCreditsToDestinations(rows, entry.manager.signerHandle, account)
        array(AddressesResults.updatedBalances(updated))
    }

    // ── Withdrawals to Core ────────────────────────────────────────────

    /** `WithdrawalFees.defaultCoreFeePerByte`. */
    override fun defaultWithdrawalCoreFeePerByte(promise: Promise) = calls.run(promise) {
        WithdrawalFees.defaultCoreFeePerByte.toDouble()
    }

    /** `ManagedPlatformWallet.coreWallet().nextReceiveAddress(accountIndex)`. */
    override fun nextCoreReceiveAddress(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        wallet(managerId, walletId).coreWallet().nextReceiveAddress(account)
    }

    /** `ManagedPlatformWallet.preflightWithdrawal(accountIndex, coreFeePerByte)`. */
    override fun preflightPlatformWithdrawal(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        coreFeePerByte: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        val fee = Marshal.count(coreFeePerByte, "coreFeePerByte")
        map(AddressesResults.preflight(wallet(managerId, walletId).preflightWithdrawal(account, fee)))
    }

    /** Not available: the Kotlin SDK has no amount preflight. */
    override fun preflightPlatformWithdrawalAmount(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        amount: String?,
        coreFeePerByte: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
        Marshal.count(accountIndex, "accountIndex")
        Marshal.long(Marshal.present(amount, "amount"), "amount")
        Marshal.count(coreFeePerByte, "coreFeePerByte")
        unavailable("preflightPlatformWithdrawalAmount", "preflightWithdrawal(amountCredits)")
    }

    /** `ManagedPlatformWallet.preflightWithdrawalReason(accountIndex, coreFeePerByte)`. */
    override fun preflightPlatformWithdrawalReason(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        coreFeePerByte: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        val fee = Marshal.count(coreFeePerByte, "coreFeePerByte")
        wallet(managerId, walletId).preflightWithdrawalReason(account, fee)
    }

    /** `ManagedPlatformWallet.withdrawCredits(coreAddress, coreFeePerByte, signerHandle, accountIndex)`. */
    override fun withdrawPlatformCredits(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        coreAddress: String?,
        coreFeePerByte: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        val address = Marshal.present(coreAddress, "coreAddress")
        val fee = Marshal.count(coreFeePerByte, "coreFeePerByte")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        array(AddressesResults.updatedBalances(wallet.withdrawCredits(address, fee, entry.manager.signerHandle, account)))
    }

    /** Not available: the Kotlin SDK has no amount withdrawal. */
    override fun withdrawPlatformCreditsAmount(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        walletIdBytes(walletId)
        val given = Args.of(args, "args")
        given.count("accountIndex")
        given.string("coreAddress")
        given.decimal("amount")
        given.count("coreFeePerByte")
        unavailable("withdrawPlatformCreditsAmount", "withdrawCredits(amountCredits)")
    }

    // ── Funding from a Core asset lock ─────────────────────────────────

    /**
     * `ManagedPlatformWallet.fundFromAssetLock(amountDuffs, fundingAccountIndex,
     * platformAccountIndex, recipients, signerHandle, coreSignerHandle)`. The
     * Kotlin SDK takes no fee ceiling: a `maxFeeDuffs` given is refused.
     */
    override fun fundPlatformAddressesFromAssetLock(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(args, "args")
        val amount = given.decimal("amountDuffs")
        val funding = given.count("fundingAccountIndex")
        val platform = given.count("platformAccountIndex")
        val recipients = AddressesArgs.fundingRecipients(args, "args", "recipients")
        refuseMaxFee(given)
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val updated = wallet.fundFromAssetLock(
            amountDuffs = amount,
            fundingAccountIndex = funding,
            platformAccountIndex = platform,
            recipients = recipients,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        array(AddressesResults.updatedBalances(updated))
    }

    /** `ManagedPlatformWallet.fundFromAssetLockToDestinations(...)`; no fee ceiling, as above. */
    override fun fundPlatformAddressesFromAssetLockToDestinations(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(args, "args")
        val amount = given.decimal("amountDuffs")
        val funding = given.count("fundingAccountIndex")
        val platform = given.count("platformAccountIndex")
        val destinations = AddressesArgs.destinationFundings(args, "args", "destinations")
        refuseMaxFee(given)
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val updated = wallet.fundFromAssetLockToDestinations(
            amountDuffs = amount,
            fundingAccountIndex = funding,
            platformAccountIndex = platform,
            destinations = destinations,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        array(AddressesResults.updatedBalances(updated))
    }

    /** A `maxFeeDuffs` is read for its type, then refused: the Kotlin SDK's funding calls take no fee ceiling. */
    private fun refuseMaxFee(given: Args) {
        if (given.optString("maxFeeDuffs")?.let { Marshal.long(it, "args.maxFeeDuffs") } != null) {
            unavailable("args.maxFeeDuffs", "fee ceiling on fundFromAssetLock")
        }
    }

    /** `ManagedPlatformWallet.resumeFundFromAssetLock(outPointTxid, outPointVout, platformAccountIndex, recipients, signerHandle, coreSignerHandle)`. */
    override fun resumeFundPlatformAddressesFromAssetLock(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(args, "args")
        val txid = given.hex("outPointTxid", AddressesArgs.TXID_LENGTH)
        val vout = given.count("outPointVout")
        val platform = given.count("platformAccountIndex")
        val recipients = AddressesArgs.fundingRecipients(args, "args", "recipients")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val updated = wallet.resumeFundFromAssetLock(
            outPointTxid = txid,
            outPointVout = vout,
            platformAccountIndex = platform,
            recipients = recipients,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        array(AddressesResults.updatedBalances(updated))
    }

    /** `ManagedPlatformWallet.resumeFundFromAssetLockToDestinations(...)`. */
    override fun resumeFundPlatformAddressesFromAssetLockToDestinations(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(args, "args")
        val txid = given.hex("outPointTxid", AddressesArgs.TXID_LENGTH)
        val vout = given.count("outPointVout")
        val platform = given.count("platformAccountIndex")
        val destinations = AddressesArgs.destinationFundings(args, "args", "destinations")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val updated = wallet.resumeFundFromAssetLockToDestinations(
            outPointTxid = txid,
            outPointVout = vout,
            platformAccountIndex = platform,
            destinations = destinations,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        array(AddressesResults.updatedBalances(updated))
    }

    /** The wallet's rows of `DashDatabase.assetLockDao().observeByWallet(walletId)`, their current value. */
    override fun walletAssetLocks(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        val rows = entry.database.assetLockDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map(AddressesResults::assetLockRow))
    }

    // ── Post-quantum (P2PQKH) addresses: not in the Kotlin SDK ─────────

    private fun managerAndWallet(managerId: String?, walletId: String?) {
        Marshal.present(managerId, "managerId")
        calls.walletIdBytes(walletId)
    }

    /** Not available: the Kotlin SDK has no P2PQKH address API. */
    override fun postQuantumAddresses(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        managerAndWallet(managerId, walletId)
        unavailable("postQuantumAddresses", "p2pqkhAddresses")
    }

    /** Not available: the Kotlin SDK has no P2PQKH address API. */
    override fun postQuantumBalance(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        managerAndWallet(managerId, walletId)
        unavailable("postQuantumBalance", "p2pqkhBalance")
    }

    /** Not available: the Kotlin SDK has no P2PQKH address API. */
    override fun postQuantumAddressesAwaitingStorage(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            managerAndWallet(managerId, walletId)
            unavailable("postQuantumAddressesAwaitingStorage", "p2pqkhAddressesAwaitingStorage")
        }

    /** Not available: the Kotlin SDK has no P2PQKH address API. */
    override fun postQuantumReceiveAddress(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        managerAndWallet(managerId, walletId)
        val given = Args.of(options, "options")
        given.optCount("accountIndex")
        given.optNumber("keyType")?.let { AddressesArgs.byte(it, "options.keyType") }
        unavailable("postQuantumReceiveAddress", "p2pqkhReceiveAddress")
    }

    /** Not available: the Kotlin SDK has no P2PQKH address API. */
    override fun postQuantumAddressesToDerive(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        managerAndWallet(managerId, walletId)
        Args.of(options, "options").optNumber("keyType")?.let { AddressesArgs.byte(it, "options.keyType") }
        unavailable("postQuantumAddressesToDerive", "p2pqkhAddressesToDerive")
    }

    /** Not available: the Kotlin SDK has no P2PQKH address API. */
    override fun derivePostQuantumAddresses(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        managerAndWallet(managerId, walletId)
        Args.of(options, "options").optNumber("keyType")?.let { AddressesArgs.byte(it, "options.keyType") }
        unavailable("derivePostQuantumAddresses", "deriveP2pqkhAddresses")
    }

    /** Not available: the Kotlin SDK has no P2PQKH address API. */
    override fun refreshPostQuantumAddresses(
        managerId: String?,
        walletId: String?,
        addresses: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        managerAndWallet(managerId, walletId)
        AddressesArgs.rows(addresses, "addresses").forEach { row ->
            row.hash("hash", 32)
            row.bytes("destination")
            row.args.string("bech32m")
        }
        unavailable("refreshPostQuantumAddresses", "refreshP2pqkhAddresses")
    }

    // ── Address queries ────────────────────────────────────────────────

    /** `PlatformAddressText.storageBytes(bech32m)`. */
    override fun platformAddressStorageBytes(bech32m: String?, promise: Promise) = calls.run(promise) {
        Marshal.hex(PlatformAddressText.storageBytes(Marshal.present(bech32m, "bech32m")))
    }

    /** `Sdk.addresses.fetchInfo(address)`, its JSON read; an address Platform does not have is `null`. */
    override fun getAddressInfo(managerId: String?, address: String?, promise: Promise) = calls.run(promise) {
        val bytes = Marshal.bytes(Marshal.present(address, "address"), "address")
        AddressesResults.addressInfo(entry(managerId).sdk.addresses.fetchInfo(bytes))?.let(::map)
    }

    /** `Sdk.addresses.fetchInfos(addresses)`, its JSON read, in its order. */
    override fun getAddressInfos(managerId: String?, addresses: ReadableArray?, promise: Promise) = calls.run(promise) {
        val list = AddressesArgs.byteStrings(addresses, "addresses")
        array(AddressesResults.addressInfos(entry(managerId).sdk.addresses.fetchInfos(list)))
    }

    /** `Sdk.addresses.fetchPublicKeys(addresses)`. */
    override fun getAddressPublicKeys(managerId: String?, addresses: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            val list = AddressesArgs.byteStrings(addresses, "addresses")
            array(entry(managerId).sdk.addresses.fetchPublicKeys(list).map(AddressesResults::publicKeyEntry))
        }

    // ── Address sync queries ───────────────────────────────────────────

    /** `Sdk.addressSync.trunkState()`. */
    override fun getAddressTrunkState(managerId: String?, promise: Promise) = calls.run(promise) {
        map(AddressesResults.trunkState(entry(managerId).sdk.addressSync.trunkState()))
    }

    /** `Sdk.addressSync.branchState(key, depth, expectedHash, checkpointHeight)`. */
    override fun getAddressBranchState(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = Args.of(args, "args")
        val key = Marshal.bytes(given.string("key"), "args.key")
        val depth = given.count("depth")
        val expectedHash = given.hex("expectedHash", 32)
        val checkpointHeight = given.decimal("checkpointHeight")
        val state = entry(managerId).sdk.addressSync.branchState(key, depth, expectedHash, checkpointHeight)
        map(AddressesResults.branchState(state))
    }

    /** `Sdk.addressSync.branchQueryDepth(estimatedCount)`. */
    override fun addressBranchQueryDepth(managerId: String?, estimatedCount: String?, promise: Promise) =
        calls.run(promise) {
            val count = Marshal.long(Marshal.present(estimatedCount, "estimatedCount"), "estimatedCount")
            entry(managerId).sdk.addressSync.branchQueryDepth(count).toDouble()
        }

    /** `Sdk.addressSync.recentBalanceChanges(startHeight)`. */
    override fun getRecentAddressBalanceChanges(managerId: String?, startHeight: String?, promise: Promise) =
        calls.run(promise) {
            val height = Marshal.long(Marshal.present(startHeight, "startHeight"), "startHeight")
            array(AddressesResults.recentChanges(entry(managerId).sdk.addressSync.recentBalanceChanges(height)))
        }

    /** `Sdk.addressSync.compactedBalanceChanges(startBlockHeight)`. */
    override fun getCompactedAddressBalanceChanges(
        managerId: String?,
        startBlockHeight: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val height = Marshal.long(Marshal.present(startBlockHeight, "startBlockHeight"), "startBlockHeight")
        array(AddressesResults.compactedChanges(entry(managerId).sdk.addressSync.compactedBalanceChanges(height)))
    }

    companion object {
        const val NAME = NativeDashSdkAddressesSpec.NAME
    }
}
