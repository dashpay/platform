package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.queries.PlatformAddressText
import org.dashfoundation.dashsdk.queries.addressSync
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryStop
import org.dashfoundation.dashsdk.wallet.WithdrawalFees
import org.dashfoundation.dashsdk.wallet.deriveP2pqkhAddresses
import org.dashfoundation.dashsdk.wallet.discoverP2pqkhAddresses
import org.dashfoundation.dashsdk.wallet.p2pqkhAddresses
import org.dashfoundation.dashsdk.wallet.p2pqkhAddressesAwaitingStorage
import org.dashfoundation.dashsdk.wallet.p2pqkhAddressesToDerive
import org.dashfoundation.dashsdk.wallet.p2pqkhBalance
import org.dashfoundation.dashsdk.wallet.p2pqkhReceiveAddress
import org.dashfoundation.dashsdk.wallet.platformAddressBalanceHistory
import org.dashfoundation.dashsdk.wallet.preflightWithdrawalWithP2pqkh
import org.dashfoundation.dashsdk.wallet.refreshP2pqkhAddresses
import org.dashfoundation.dashsdk.wallet.totalCredits
import org.dashfoundation.dashsdk.wallet.transferWithP2pqkh
import org.dashfoundation.dashsdk.wallet.withdrawWithP2pqkh
import org.dashfoundation.dashsdk.wallet.withdrawalPayout

/**
 * The Platform address area's module, `DashSdkAddresses`: the codegen spec of
 * `src/NativeDashSdkAddresses.ts` over the Kotlin SDK.
 *
 * Each method reads every argument first ([AddressesArgs], [Args],
 * [Marshal]), then makes one Kotlin SDK call and converts its result
 * ([AddressesResults]). The Platform address calls are on the wallet's
 * `ManagedPlatformWallet`, signing with the manager's `signerHandle` (and
 * `mnemonicResolverHandle` for an asset lock and for the post-quantum
 * addresses' mnemonic, which Rust reads only when it may spend from one).
 */
class DashSdkAddressesModule(reactContext: ReactApplicationContext) : NativeDashSdkAddressesSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** The searches for post-quantum addresses in flight, which JavaScript can stop. */
    private val discoveries = PostQuantumDiscoveries(::P2pqkhDiscoveryStop, P2pqkhDiscoveryStop::stop)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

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

    /** `ManagedPlatformWallet.totalCredits()`, its P2PQKH addresses included. */
    override fun platformAddressTotalCredits(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        Marshal.decimal(wallet(managerId, walletId).totalCredits())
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

    /**
     * `ManagedPlatformWallet.transferCredits(outputs, signerHandle, accountIndex)`.
     * Pays P2PKH addresses only, which no network with post-quantum
     * addresses credits, so there are none to spend from.
     */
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

    /** `ManagedPlatformWallet.transferWithP2pqkh(accountIndex, null, destinations, signerHandle, resolverHandle)`: Rust picks the inputs. */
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
        val updated = wallet.transferWithP2pqkh(
            accountIndex = account,
            inputs = null,
            destinations = rows,
            signerHandle = entry.manager.signerHandle,
            resolverHandle = entry.manager.mnemonicResolverHandle,
        )
        array(AddressesResults.updatedBalances(updated))
    }

    // ── Withdrawals to Core ────────────────────────────────────────────

    /** `WithdrawalFees.defaultCoreFeePerByte`. */
    override fun defaultWithdrawalCoreFeePerByte(promise: Promise) = calls.run(promise) {
        WithdrawalFees.defaultCoreFeePerByte.toDouble()
    }

    /** `PlatformWalletManager.withdrawalPayout(amountCredits, coreFeePerByte)`. */
    override fun withdrawalPayout(
        managerId: String?,
        amountCredits: String?,
        coreFeePerByte: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val amount = Marshal.long(Marshal.present(amountCredits, "amountCredits"), "amountCredits")
        val fee = coreFeePerByte?.let { Marshal.count(it, "coreFeePerByte") } ?: WithdrawalFees.defaultCoreFeePerByte
        map(AddressesResults.withdrawalPayout(entry(managerId).manager.withdrawalPayout(amount, fee)))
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

    /** `ManagedPlatformWallet.preflightWithdrawalWithP2pqkh(accountIndex, coreFeePerByte, signerHandle)`. */
    override fun preflightPlatformWithdrawal(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        coreFeePerByte: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        val fee = Marshal.count(coreFeePerByte, "coreFeePerByte")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        map(AddressesResults.preflight(wallet.preflightWithdrawalWithP2pqkh(account, fee, entry.manager.signerHandle)))
    }

    /** `ManagedPlatformWallet.preflightWithdrawalWithP2pqkh(accountIndex, amountCredits, coreFeePerByte, signerHandle)`. */
    override fun preflightPlatformWithdrawalAmount(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        amount: String?,
        coreFeePerByte: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        val credits = Marshal.long(Marshal.present(amount, "amount"), "amount")
        val fee = Marshal.count(coreFeePerByte, "coreFeePerByte")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val preflight = wallet.preflightWithdrawalWithP2pqkh(
            accountIndex = account,
            amountCredits = credits,
            coreFeePerByte = fee,
            signerHandle = entry.manager.signerHandle,
        )
        map(AddressesResults.amountPreflight(preflight))
    }

    /** The `reason` of `ManagedPlatformWallet.preflightWithdrawalWithP2pqkh(accountIndex, coreFeePerByte, signerHandle)`. */
    override fun preflightPlatformWithdrawalReason(
        managerId: String?,
        walletId: String?,
        accountIndex: Double?,
        coreFeePerByte: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val account = Marshal.count(accountIndex, "accountIndex")
        val fee = Marshal.count(coreFeePerByte, "coreFeePerByte")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        wallet.preflightWithdrawalWithP2pqkh(account, fee, entry.manager.signerHandle).reason
    }

    /** `ManagedPlatformWallet.withdrawWithP2pqkh(accountIndex, coreAddress, coreFeePerByte, signerHandle, resolverHandle)`. */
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
        val updated = wallet.withdrawWithP2pqkh(
            accountIndex = account,
            coreAddress = address,
            coreFeePerByte = fee,
            signerHandle = entry.manager.signerHandle,
            resolverHandle = entry.manager.mnemonicResolverHandle,
        )
        array(AddressesResults.updatedBalances(updated))
    }

    /** `ManagedPlatformWallet.withdrawWithP2pqkh(accountIndex, coreAddress, amountCredits, coreFeePerByte, signerHandle, resolverHandle)`. */
    override fun withdrawPlatformCreditsAmount(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(args, "args")
        val account = given.count("accountIndex")
        val address = given.string("coreAddress")
        val amount = given.decimal("amount")
        val fee = given.count("coreFeePerByte")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val updated = wallet.withdrawWithP2pqkh(
            accountIndex = account,
            coreAddress = address,
            amountCredits = amount,
            coreFeePerByte = fee,
            signerHandle = entry.manager.signerHandle,
            resolverHandle = entry.manager.mnemonicResolverHandle,
        )
        array(AddressesResults.updatedBalances(updated))
    }

    // ── Funding from a Core asset lock ─────────────────────────────────

    /**
     * `ManagedPlatformWallet.fundFromAssetLock(amountDuffs, fundingAccountIndex,
     * platformAccountIndex, recipients, signerHandle, coreSignerHandle,
     * maxFeeDuffs)`; an omitted `maxFeeDuffs` is no ceiling.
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
        val maxFee = maxFeeDuffs(given)
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val updated = wallet.fundFromAssetLock(
            amountDuffs = amount,
            fundingAccountIndex = funding,
            platformAccountIndex = platform,
            recipients = recipients,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
            maxFeeDuffs = maxFee,
        )
        array(AddressesResults.updatedBalances(updated))
    }

    /** `ManagedPlatformWallet.fundFromAssetLockToDestinations(...)`, with `maxFeeDuffs` as above. */
    override fun fundPlatformAddressesFromAssetLockToDestinations(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { fundToDestinations(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [fundPlatformAddressesFromAssetLockToDestinations] with
     * `ManagedPlatformWallet.fundFromAssetLockToDestinationsWithWaitResult`: `WalletWriteResult`.
     */
    override fun fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { fundToDestinations(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.fundToDestinations(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = Args.of(args, "args")
        val amount = given.decimal("amountDuffs")
        val funding = given.count("fundingAccountIndex")
        val platform = given.count("platformAccountIndex")
        val destinations = AddressesArgs.destinationFundings(args, "args", "destinations")
        val maxFee = maxFeeDuffs(given)
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        if (!wantWaitResult) {
            val updated = wallet.fundFromAssetLockToDestinations(
                amountDuffs = amount,
                fundingAccountIndex = funding,
                platformAccountIndex = platform,
                destinations = destinations,
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
                maxFeeDuffs = maxFee,
            )
            return array(AddressesResults.updatedBalances(updated))
        }
        val written = wallet.fundFromAssetLockToDestinationsWithWaitResult(
            amountDuffs = amount,
            fundingAccountIndex = funding,
            platformAccountIndex = platform,
            destinations = destinations,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
            maxFeeDuffs = maxFee,
        )
        return map(BatchMarshal.walletWriteResult(AddressesResults.updatedBalances(written.value), written.evidence))
    }

    /** The optional `maxFeeDuffs`, a decimal string; omitted is no ceiling (`null`). */
    private fun maxFeeDuffs(given: Args): Long? =
        given.optString("maxFeeDuffs")?.let { Marshal.long(it, "args.maxFeeDuffs") }

    /** `ManagedPlatformWallet.resumeFundFromAssetLock(outPointTxid, outPointVout, platformAccountIndex, recipients, signerHandle, coreSignerHandle)`. */
    override fun resumeFundPlatformAddressesFromAssetLock(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(args, "args")
        val txid = given.txid("outPointTxid")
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
    ) = calls.run(promise) { resumeFundToDestinations(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [resumeFundPlatformAddressesFromAssetLockToDestinations] with
     * `ManagedPlatformWallet.resumeFundFromAssetLockToDestinationsWithWaitResult`: `WalletWriteResult`.
     */
    override fun resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { resumeFundToDestinations(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.resumeFundToDestinations(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = Args.of(args, "args")
        val txid = given.txid("outPointTxid")
        val vout = given.count("outPointVout")
        val platform = given.count("platformAccountIndex")
        val destinations = AddressesArgs.destinationFundings(args, "args", "destinations")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        if (!wantWaitResult) {
            val updated = wallet.resumeFundFromAssetLockToDestinations(
                outPointTxid = txid,
                outPointVout = vout,
                platformAccountIndex = platform,
                destinations = destinations,
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
            )
            return array(AddressesResults.updatedBalances(updated))
        }
        val written = wallet.resumeFundFromAssetLockToDestinationsWithWaitResult(
            outPointTxid = txid,
            outPointVout = vout,
            platformAccountIndex = platform,
            destinations = destinations,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        return map(BatchMarshal.walletWriteResult(AddressesResults.updatedBalances(written.value), written.evidence))
    }

    /** The wallet's rows of `DashDatabase.assetLockDao().observeByWallet(walletId)`, their current value. */
    override fun walletAssetLocks(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        val rows = entry.database.assetLockDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map(AddressesResults::assetLockRow))
    }

    // ── Post-quantum (P2PQKH) addresses ────────────────────────────────
    //
    // An omitted option is left out of the Kotlin SDK call, so the SDK's own
    // default parameter applies; the glue names no default.

    /** `ManagedPlatformWallet.p2pqkhAddresses()`. */
    override fun postQuantumAddresses(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        array(wallet(managerId, walletId).p2pqkhAddresses().map(AddressesResults::postQuantumRecord))
    }

    /** `ManagedPlatformWallet.p2pqkhBalance()`. */
    override fun postQuantumBalance(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        map(AddressesResults.postQuantumBalance(wallet(managerId, walletId).p2pqkhBalance()))
    }

    /** `ManagedPlatformWallet.p2pqkhAddressesAwaitingStorage()`. */
    override fun postQuantumAddressesAwaitingStorage(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            array(wallet(managerId, walletId).p2pqkhAddressesAwaitingStorage().map(AddressesResults::postQuantumAddress))
        }

    /** `ManagedPlatformWallet.p2pqkhReceiveAddress(accountIndex, keyType)`. */
    override fun postQuantumReceiveAddress(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(options, "options")
        val account = given.optCount("accountIndex")
        val keyType = given.optNumber("keyType")?.let { AddressesArgs.byte(it, "options.keyType") }
        val wallet = wallet(managerId, walletId)
        val address = when {
            account != null && keyType != null -> wallet.p2pqkhReceiveAddress(accountIndex = account, keyType = keyType)
            account != null -> wallet.p2pqkhReceiveAddress(accountIndex = account)
            keyType != null -> wallet.p2pqkhReceiveAddress(keyType = keyType)
            else -> wallet.p2pqkhReceiveAddress()
        }
        map(AddressesResults.postQuantumAddress(address))
    }

    /** `ManagedPlatformWallet.p2pqkhAddressesToDerive(keyType)`. */
    override fun postQuantumAddressesToDerive(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val keyType = Args.of(options, "options").optNumber("keyType")?.let { AddressesArgs.byte(it, "options.keyType") }
        val wallet = wallet(managerId, walletId)
        val count = if (keyType != null) wallet.p2pqkhAddressesToDerive(keyType) else wallet.p2pqkhAddressesToDerive()
        Marshal.decimal(count)
    }

    /** `ManagedPlatformWallet.deriveP2pqkhAddresses(mnemonicResolverHandle, keyType)`. */
    override fun derivePostQuantumAddresses(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val keyType = Args.of(options, "options").optNumber("keyType")?.let { AddressesArgs.byte(it, "options.keyType") }
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val resolver = entry.manager.mnemonicResolverHandle
        val records = if (keyType != null) {
            wallet.deriveP2pqkhAddresses(resolver, keyType)
        } else {
            wallet.deriveP2pqkhAddresses(resolver)
        }
        array(records.map(AddressesResults::postQuantumRecord))
    }

    /** `ManagedPlatformWallet.refreshP2pqkhAddresses(addresses)`. */
    override fun refreshPostQuantumAddresses(
        managerId: String?,
        walletId: String?,
        addresses: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val list = AddressesArgs.postQuantumAddresses(addresses, "addresses")
        array(wallet(managerId, walletId).refreshP2pqkhAddresses(list).map(AddressesResults::postQuantumRecord))
    }

    /**
     * `PlatformWalletManager.discoverP2pqkhAddresses(walletId, keyType, stop)`.
     * The search is registered here, as the module takes the call, so that
     * [stopPostQuantumDiscovery] cannot come too early.
     */
    override fun discoverPostQuantumAddresses(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        searchId: String?,
        promise: Promise,
    ) {
        val begun = searchId?.let(discoveries::begin)
        // Ended as the promise settles: a call cancelled before it started
        // runs nothing of the block.
        calls.run(promise, onSettled = { begun?.let(discoveries::end) }) {
            val search = Marshal.present(begun, "searchId")
            val keyType = Args.of(options, "options").optNumber("keyType")
                ?.let { AddressesArgs.byte(it, "options.keyType") }
            val id = walletIdBytes(walletId)
            val manager = manager(managerId)
            val discovery = discoveries.withStop(search) { stop ->
                if (keyType != null) {
                    manager.discoverP2pqkhAddresses(id, keyType = keyType, stop = stop)
                } else {
                    manager.discoverP2pqkhAddresses(id, stop = stop)
                }
            }
            map(AddressesResults.postQuantumDiscovery(discovery))
        }
    }

    /**
     * `P2pqkhDiscoveryStop.stop()`. No promise: an id that names no running
     * search is ignored, and a failure is logged, as one thrown here would
     * end the app.
     */
    override fun stopPostQuantumDiscovery(searchId: String?) {
        try {
            searchId?.let(discoveries::stop)
        } catch (error: Exception) {
            calls.logFailure("Could not stop a search for post-quantum addresses", error)
        }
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
