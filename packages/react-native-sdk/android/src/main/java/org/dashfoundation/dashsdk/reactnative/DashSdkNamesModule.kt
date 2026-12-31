package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.wallet.syncDpnsNames

/**
 * The DPNS names area's module, `DashSdkNames`: the codegen spec of
 * `src/NativeDashSdkNames.ts` over the Kotlin SDK.
 *
 * Each call reads every argument inside [ModuleCalls.run] first, then makes
 * one Kotlin SDK call and converts its result ([NamesResults]). The
 * marketplace and registration calls are made with the loaded wallet's
 * handle and the manager's `signerHandle`, as the first module's are.
 */
class DashSdkNamesModule(reactContext: ReactApplicationContext) : NativeDashSdkNamesSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    // ── Background DPNS sync ───────────────────────────────────────────

    /** `PlatformWalletManager.startDpnsSync()`. */
    override fun startDpnsSync(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).startDpnsSync()
        null
    }

    /** `PlatformWalletManager.stopDpnsSync()`. */
    override fun stopDpnsSync(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).stopDpnsSync()
        null
    }

    /** `PlatformWalletManager.isDpnsSyncRunning()`. */
    override fun isDpnsSyncRunning(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).isDpnsSyncRunning()
    }

    /** `PlatformWalletManager.isDpnsSyncing()`. */
    override fun isDpnsSyncing(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).isDpnsSyncing()
    }

    /** `PlatformWalletManager.setDpnsSyncInterval(seconds)`, which refuses `0` itself. */
    override fun setDpnsSyncInterval(managerId: String?, seconds: String?, promise: Promise) = calls.run(promise) {
        val interval = Marshal.long(Marshal.present(seconds, "seconds"), "seconds")
        manager(managerId).setDpnsSyncInterval(interval)
        null
    }

    /** `PlatformWalletManager.dpnsSyncNow()`. */
    override fun dpnsSyncNow(managerId: String?, promise: Promise) = calls.run(promise) {
        map(NamesResults.syncSummary(manager(managerId).dpnsSyncNow()))
    }

    /** `PlatformWalletManager.dpnsLastSyncUnixSeconds()`. */
    override fun dpnsLastSyncUnixSeconds(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.decimal(manager(managerId).dpnsLastSyncUnixSeconds())
    }

    // ── Registration ───────────────────────────────────────────────────

    /** `Sdk.dpns.checkAvailability(label)`, its JSON as `NativeDpnsAvailability`. */
    override fun dpnsCheckAvailability(managerId: String?, name: String?, promise: Promise) = calls.run(promise) {
        val label = Marshal.present(name, "name")
        val json = entry(managerId).sdk.dpns.checkAvailability(label)
            ?: throw BridgeException("dpns.checkAvailability returned no result")
        map(NamesResults.availability(json))
    }

    /** `Sdk.dpns.contestFundToJoin(name)`: credits as a decimal string, `null` for a name that joins no contest. */
    override fun dpnsContestFundToJoin(managerId: String?, name: String?, promise: Promise) = calls.run(promise) {
        val label = Marshal.present(name, "name")
        entry(managerId).sdk.dpns.contestFundToJoin(label)?.let(Marshal::decimal)
    }

    /** `identityRegistration.registerDpnsName(walletHandle, identityId, label, signerHandle, maxContestFund)`. */
    override fun registerDpnsName(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        name: String?,
        maxContestFund: String?,
        promise: Promise,
    ) = calls.run(promise) { registerDpnsName(managerId, walletId, identityId, name, maxContestFund, wantWaitResult = false) }

    /**
     * [registerDpnsName] with `identityRegistration.registerDpnsNameWithWaitResult`: `WalletWriteResult`, its
     * evidence up to three steps in the order they were sent.
     */
    override fun registerDpnsNameWithWaitResult(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        name: String?,
        maxContestFund: String?,
        promise: Promise,
    ) = calls.run(promise) { registerDpnsName(managerId, walletId, identityId, name, maxContestFund, wantWaitResult = true) }

    private suspend fun ModuleCalls.registerDpnsName(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        name: String?,
        maxContestFund: String?,
        wantWaitResult: Boolean,
    ): Any? {
        val identity = identityIdBytes(identityId, "identityId")
        val label = Marshal.present(name, "name")
        val fund = maxContestFund?.let(NamesResults::maxContestFund)
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val registration = entry.manager.identityRegistration
        if (!wantWaitResult) {
            return registration.registerDpnsName(
                walletHandle = wallet.handle,
                identityId = identity,
                label = label,
                signerHandle = entry.manager.signerHandle,
                maxContestFund = fund,
            )
        }
        val written = registration.registerDpnsNameWithWaitResult(
            walletHandle = wallet.handle,
            identityId = identity,
            label = label,
            signerHandle = entry.manager.signerHandle,
            maxContestFund = fund,
        )
        return map(BatchMarshal.walletWriteResult(written.value, written.evidence))
    }

    // ── An identity's names ────────────────────────────────────────────

    /**
     * `DashDatabase.dpnsNameDao().observeByIdentity(identityId, network)`, its
     * current value: the names the identity owns on the manager's network,
     * which the Kotlin SDK's query selects.
     */
    override fun identityDpnsNames(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val entry = entry(managerId)
        val rows = entry.database.dpnsNameDao().observeByIdentity(identity, entry.network.ffiValue).first()
        array(rows.map(NamesResults::storedName))
    }

    /** `ManagedPlatformWallet.syncDpnsNames(identityId)`: the number of labels added. */
    override fun syncDpnsNames(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            val wallet = entry(managerId).wallet(walletIdBytes(walletId))
            // A u32, which a JavaScript number carries exactly.
            wallet.syncDpnsNames(identity).toDouble()
        }

    /** `identityRegistration.contestedDpnsNames(walletHandle, identityId)`. */
    override fun contestedDpnsNames(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            map(NamesResults.contested(entry.manager.identityRegistration.contestedDpnsNames(wallet.handle, identity)))
        }

    // ── Giving a name up ───────────────────────────────────────────────

    /** `dpnsMarketplace.giveUpChoices(walletHandle, ownerIdentityId, name)`. */
    override fun dpnsNameGiveUpChoices(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val label = Marshal.present(name, "name")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        map(NamesResults.giveUpChoices(entry.manager.dpnsMarketplace.giveUpChoices(wallet.handle, owner, label)))
    }

    /** `dpnsMarketplace.giveUpName(walletHandle, ownerIdentityId, name, expectedDocumentId, method, signerHandle)`. */
    override fun giveUpDpnsName(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { giveUpDpnsName(managerId, walletId, args, wantWaitResult = false) }

    /** [giveUpDpnsName] with `dpnsMarketplace.giveUpNameWithWaitResult`: `WalletWriteResult`. */
    override fun giveUpDpnsNameWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { giveUpDpnsName(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.giveUpDpnsName(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = Args.of(args, "args")
        val owner = given.hex("ownerIdentityId", ByteLength.IDENTITY_ID)
        val label = given.string("name")
        val document = given.hex("expectedDocumentId", DOCUMENT_ID_LENGTH)
        val method = NamesResults.giveUpMethod(given.string("method"), "args.method")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val marketplace = entry.manager.dpnsMarketplace
        if (!wantWaitResult) {
            val result = marketplace.giveUpName(
                walletHandle = wallet.handle,
                ownerIdentityId = owner,
                name = label,
                expectedDocumentId = document,
                method = method,
                signerHandle = entry.manager.signerHandle,
            )
            return map(NamesResults.givenUp(result))
        }
        val written = marketplace.giveUpNameWithWaitResult(
            walletHandle = wallet.handle,
            ownerIdentityId = owner,
            name = label,
            expectedDocumentId = document,
            method = method,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(NamesResults.givenUp(written.value), written.evidence))
    }

    /** `dpnsMarketplace.giveUpClearsMainName(mainName, givenUpName)`. */
    override fun dpnsGiveUpClearsMainName(
        managerId: String?,
        mainName: String?,
        givenUpName: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val givenUp = Marshal.present(givenUpName, "givenUpName")
        manager(managerId).dpnsMarketplace.giveUpClearsMainName(mainName, givenUp)
    }

    // ── Marketplace ────────────────────────────────────────────────────

    /** `dpnsMarketplace.myNames(walletHandle, identityId)`. */
    override fun myDpnsMarketplaceNames(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityId?.let { Marshal.bytes(it, "identityId", ByteLength.IDENTITY_ID) }
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        array(entry.manager.dpnsMarketplace.myNames(wallet.handle, identity).map(NamesResults::nameState))
    }

    /** `dpnsMarketplace.search(walletHandle, prefix[, limit], startAfter)`. */
    override fun searchDpnsMarketplace(
        managerId: String?,
        walletId: String?,
        prefix: String?,
        limit: Double?,
        startAfter: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val text = Marshal.present(prefix, "prefix")
        val count = limit?.let { Marshal.count(it, "limit") }
        val after = startAfter?.let { Marshal.bytes(it, "startAfter", DOCUMENT_ID_LENGTH) }
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val marketplace = entry.manager.dpnsMarketplace
        // Only what the host passed is passed: an omitted limit keeps the
        // Kotlin SDK's default.
        val names = if (count != null) {
            marketplace.search(wallet.handle, text, count, after)
        } else {
            marketplace.search(wallet.handle, text, startAfter = after)
        }
        array(names.map(NamesResults::marketplaceName))
    }

    /** `dpnsMarketplace.nameState(walletHandle, name)`; `null` for an unregistered name. */
    override fun dpnsMarketplaceNameState(managerId: String?, walletId: String?, name: String?, promise: Promise) =
        calls.run(promise) {
            val label = Marshal.present(name, "name")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            entry.manager.dpnsMarketplace.nameState(wallet.handle, label)?.let { map(NamesResults.marketplaceName(it)) }
        }

    /** `dpnsMarketplace.history(walletHandle, name)`. */
    override fun dpnsNameHistory(managerId: String?, walletId: String?, name: String?, promise: Promise) =
        calls.run(promise) {
            val label = Marshal.present(name, "name")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            array(entry.manager.dpnsMarketplace.history(wallet.handle, label).map(NamesResults::historyEvent))
        }

    /** `dpnsMarketplace.setPrice(walletHandle, ownerIdentityId, name, priceCredits, signerHandle)`. */
    override fun setDpnsNamePrice(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        priceCredits: String?,
        promise: Promise,
    ) = calls.run(promise) { setDpnsNamePrice(managerId, walletId, ownerIdentityId, name, priceCredits, wantWaitResult = false) }

    /** [setDpnsNamePrice] with `dpnsMarketplace.setPriceWithWaitResult`: `WalletWriteResult`. */
    override fun setDpnsNamePriceWithWaitResult(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        priceCredits: String?,
        promise: Promise,
    ) = calls.run(promise) { setDpnsNamePrice(managerId, walletId, ownerIdentityId, name, priceCredits, wantWaitResult = true) }

    private suspend fun ModuleCalls.setDpnsNamePrice(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        priceCredits: String?,
        wantWaitResult: Boolean,
    ): Any? {
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val label = Marshal.present(name, "name")
        val price = NamesResults.credits(Marshal.present(priceCredits, "priceCredits"), "priceCredits")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val marketplace = entry.manager.dpnsMarketplace
        if (!wantWaitResult) {
            val state = marketplace.setPrice(wallet.handle, owner, label, price, entry.manager.signerHandle)
            return map(NamesResults.marketplaceName(state))
        }
        val written = marketplace.setPriceWithWaitResult(wallet.handle, owner, label, price, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteResult(NamesResults.marketplaceName(written.value), written.evidence))
    }

    /** `dpnsMarketplace.delist(walletHandle, ownerIdentityId, name, signerHandle)`. */
    override fun delistDpnsName(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        promise: Promise,
    ) = calls.run(promise) { delistDpnsName(managerId, walletId, ownerIdentityId, name, wantWaitResult = false) }

    /** [delistDpnsName] with `dpnsMarketplace.delistWithWaitResult`: `WalletWriteResult`. */
    override fun delistDpnsNameWithWaitResult(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        promise: Promise,
    ) = calls.run(promise) { delistDpnsName(managerId, walletId, ownerIdentityId, name, wantWaitResult = true) }

    private suspend fun ModuleCalls.delistDpnsName(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        wantWaitResult: Boolean,
    ): Any? {
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val label = Marshal.present(name, "name")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val marketplace = entry.manager.dpnsMarketplace
        if (!wantWaitResult) {
            val state = marketplace.delist(wallet.handle, owner, label, entry.manager.signerHandle)
            return map(NamesResults.marketplaceName(state))
        }
        val written = marketplace.delistWithWaitResult(wallet.handle, owner, label, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteResult(NamesResults.marketplaceName(written.value), written.evidence))
    }

    /** `dpnsMarketplace.transfer(walletHandle, ownerIdentityId, name, recipientIdentityId, signerHandle)`. */
    override fun transferDpnsName(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        recipientIdentityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        transferDpnsName(managerId, walletId, ownerIdentityId, name, recipientIdentityId, wantWaitResult = false)
    }

    /** [transferDpnsName] with `dpnsMarketplace.transferWithWaitResult`: `WalletWriteResult`. */
    override fun transferDpnsNameWithWaitResult(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        recipientIdentityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        transferDpnsName(managerId, walletId, ownerIdentityId, name, recipientIdentityId, wantWaitResult = true)
    }

    private suspend fun ModuleCalls.transferDpnsName(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        name: String?,
        recipientIdentityId: String?,
        wantWaitResult: Boolean,
    ): Any? {
        val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
        val label = Marshal.present(name, "name")
        val recipient = identityIdBytes(recipientIdentityId, "recipientIdentityId")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val marketplace = entry.manager.dpnsMarketplace
        if (!wantWaitResult) {
            val state = marketplace.transfer(wallet.handle, owner, label, recipient, entry.manager.signerHandle)
            return map(NamesResults.marketplaceName(state))
        }
        val written = marketplace.transferWithWaitResult(wallet.handle, owner, label, recipient, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteResult(NamesResults.marketplaceName(written.value), written.evidence))
    }

    /** `dpnsMarketplace.purchase(walletHandle, purchaserIdentityId, name, expectedPriceCredits, signerHandle)`. */
    override fun purchaseDpnsName(
        managerId: String?,
        walletId: String?,
        purchaserIdentityId: String?,
        name: String?,
        expectedPriceCredits: String?,
        promise: Promise,
    ) = calls.run(promise) {
        purchaseDpnsName(managerId, walletId, purchaserIdentityId, name, expectedPriceCredits, wantWaitResult = false)
    }

    /** [purchaseDpnsName] with `dpnsMarketplace.purchaseWithWaitResult`: `WalletWriteResult`. */
    override fun purchaseDpnsNameWithWaitResult(
        managerId: String?,
        walletId: String?,
        purchaserIdentityId: String?,
        name: String?,
        expectedPriceCredits: String?,
        promise: Promise,
    ) = calls.run(promise) {
        purchaseDpnsName(managerId, walletId, purchaserIdentityId, name, expectedPriceCredits, wantWaitResult = true)
    }

    private suspend fun ModuleCalls.purchaseDpnsName(
        managerId: String?,
        walletId: String?,
        purchaserIdentityId: String?,
        name: String?,
        expectedPriceCredits: String?,
        wantWaitResult: Boolean,
    ): Any? {
        val purchaser = identityIdBytes(purchaserIdentityId, "purchaserIdentityId")
        val label = Marshal.present(name, "name")
        val price = NamesResults.credits(
            Marshal.present(expectedPriceCredits, "expectedPriceCredits"),
            "expectedPriceCredits",
        )
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val marketplace = entry.manager.dpnsMarketplace
        if (!wantWaitResult) {
            val state = marketplace.purchase(wallet.handle, purchaser, label, price, entry.manager.signerHandle)
            return map(NamesResults.marketplaceName(state))
        }
        val written = marketplace.purchaseWithWaitResult(wallet.handle, purchaser, label, price, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteResult(NamesResults.marketplaceName(written.value), written.evidence))
    }

    /** `dpnsMarketplace.sync(walletHandle)`. */
    override fun syncDpnsMarketplace(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        map(NamesResults.marketplaceSyncSummary(entry.manager.dpnsMarketplace.sync(wallet.handle)))
    }

    // ── Queries ────────────────────────────────────────────────────────

    /**
     * `Sdk.dpns.usernames(identityId[, limit])`, its JSON array as
     * `NativeDpnsUsername[]`. A `null` result (Rust returned no data) is no
     * names, as the Swift SDK reads the same result.
     */
    override fun dpnsGetUsernames(managerId: String?, identityId: String?, limit: Double?, promise: Promise) =
        calls.run(promise) {
            val identity = Marshal.present(identityId, "identityId")
            val count = limit?.let { Marshal.count(it, "limit") }
            val dpns = entry(managerId).sdk.dpns
            val json = if (count != null) dpns.usernames(identity, count) else dpns.usernames(identity)
            array(json?.let(NamesResults::usernames) ?: emptyList())
        }

    /** `Sdk.dpns.resolve(name)`, the base58 `identityId` of its JSON. */
    override fun dpnsResolve(managerId: String?, name: String?, promise: Promise) = calls.run(promise) {
        val label = Marshal.present(name, "name")
        val json = entry(managerId).sdk.dpns.resolve(label)
            ?: throw BridgeException("dpns.resolve returned no result")
        NamesResults.resolvedIdentityId(json)
    }

    /** `Sdk.dpns.search(prefix[, limit])`, its JSON array as `NativeDpnsUsername[]`. */
    override fun dpnsSearch(managerId: String?, prefix: String?, limit: Double?, promise: Promise) =
        calls.run(promise) {
            val text = Marshal.present(prefix, "prefix")
            val count = limit?.let { Marshal.count(it, "limit") }
            val dpns = entry(managerId).sdk.dpns
            val json = (if (count != null) dpns.search(text, count) else dpns.search(text))
                ?: throw BridgeException("dpns.search returned no result")
            array(NamesResults.usernames(json))
        }

    /** `Sdk.dpns.allContestedUsernames(limit, startAfter)`: the normalized labels, ascending. */
    override fun dpnsGetAllContestedUsernames(
        managerId: String?,
        limit: Double?,
        startAfter: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val count = Marshal.count(limit, "limit")
        array(entry(managerId).sdk.dpns.allContestedUsernames(count, startAfter))
    }

    /**
     * `Sdk.dpns.contestedVoteState(name[, limit])`, its JSON as
     * `NativeDpnsContestedVoteState` ([NamesResults.contestedVoteState]). Only
     * what the host passed is passed: an omitted limit keeps the SDK's default.
     */
    override fun dpnsGetContestedVoteState(managerId: String?, name: String?, limit: Double?, promise: Promise) =
        calls.run(promise) {
            val label = Marshal.present(name, "name")
            val count = limit?.let { Marshal.count(it, "limit") }
            val dpns = entry(managerId).sdk.dpns
            val json = if (count != null) dpns.contestedVoteState(label, count) else dpns.contestedVoteState(label)
            map(NamesResults.contestedVoteState(json))
        }

    /**
     * `Sdk.dpns.contestedVotersForIdentity(name, contestantId[, limit])`, its
     * JSON as `NativeDpnsContestedVoter[]`. An omitted limit keeps the SDK's
     * default (every voter).
     */
    override fun dpnsGetContestedVotersForIdentity(
        managerId: String?,
        name: String?,
        contestantId: String?,
        limit: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val label = Marshal.present(name, "name")
        val contestant = Marshal.present(contestantId, "contestantId")
        val count = limit?.let { Marshal.count(it, "limit") }
        val dpns = entry(managerId).sdk.dpns
        val json = if (count != null) {
            dpns.contestedVotersForIdentity(label, contestant, count)
        } else {
            dpns.contestedVotersForIdentity(label, contestant)
        }
        array(NamesResults.voters(json))
    }

    companion object {
        const val NAME = NativeDashSdkNamesSpec.NAME

        /** A DPNS `domain` document id, as hex: 32 bytes. */
        private const val DOCUMENT_ID_LENGTH = 32
    }
}
