package org.dashfoundation.dashsdk.reactnative

import android.util.Log
import com.facebook.react.bridge.Arguments
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddresses
import org.dashfoundation.dashsdk.wallet.ShieldedTipRecipient
import org.dashfoundation.dashsdk.wallet.ShieldedTipSource

/**
 * The Android side of `@dashevo/react-native-sdk`: the codegen spec of
 * `src/NativeDashSdk.ts` over the Kotlin SDK (`org.dashj:dash-sdk-android`).
 *
 * Every method converts its arguments (hex to bytes, decimal strings to
 * `Long`, JavaScript numbers to `Int`), forwards them to one Kotlin SDK call
 * on a coroutine, and converts the result. It validates nothing the SDK
 * validates, adds no defaults (an omitted option is an omitted Kotlin
 * argument), retries nothing and caches nothing. Every promise settles, and
 * a rejection carries `DASH_SDK_ERROR` and the [ErrorInfo] of what the SDK
 * threw. No exception leaves a method.
 */
class DashSdkModule(reactContext: ReactApplicationContext) :
    NativeDashSdkSpec(reactContext),
    ManagerOwner {

    @Volatile
    override var isTornDown: Boolean = false
        private set

    private val scope = CoroutineScope(
        SupervisorJob() + Dispatchers.IO + CoroutineExceptionHandler { _, error ->
            Log.w(TAG, "Unexpected failure in a module call", error)
        },
    )

    override fun emit(event: Map<String, Any?>) {
        try {
            emitOnEvent(Arguments.makeNativeMap(event))
        } catch (error: Throwable) {
            Log.w(TAG, "Dropped a ${event["type"]} event", error)
        }
    }

    override fun invalidate() {
        isTornDown = true
        ManagerRegistry.closeAllOwnedBy(this)
        scope.cancel()
        super.invalidate()
    }

    // ── Setup ──────────────────────────────────────────────────────────

    /** `Sdk.create(config[, contextProvider])`, `DashDatabase.create`, `WalletStorage(context[, policy])`, `PlatformWalletManager(...)`. */
    override fun openManager(options: ReadableMap, promise: Promise) = call(promise) {
        val open = OpenOptions.of(
            network = options.string("network"),
            contextProvider = options.optString("contextProvider"),
            androidKeySecurityPolicy = options.optString("androidKeySecurityPolicy"),
        )
        ManagerRegistry.open(reactApplicationContext.applicationContext, open, this)
    }

    /** `PlatformWalletManager.closeSuspending()`, then `Sdk.closeSuspending()` once no manager uses the SDK. */
    override fun closeManager(managerId: String, promise: Promise) = call(promise) {
        ManagerRegistry.close(managerId)
        null
    }

    /** `PlatformWalletManager.configureShielded(dbPath)`. */
    override fun configureShielded(managerId: String, dbPath: String, promise: Promise) = call(promise) {
        manager(managerId).configureShielded(dbPath)
        null
    }

    /** `PlatformWalletManager.loadPersistedWallets()`. */
    override fun loadWallets(managerId: String, promise: Promise) = call(promise) {
        array(manager(managerId).loadPersistedWallets().map { Marshal.hex(it.walletId) })
    }

    /** `PlatformWalletManager.createWallet(mnemonic, name, birthHeight = ...)`, which stores the mnemonic. */
    override fun createWallet(managerId: String, options: ReadableMap, promise: Promise) = call(promise) {
        val manager = manager(managerId)
        val mnemonic = options.string("mnemonic")
        val name = options.optString("name")
        val birthHeight = options.optNumber("birthHeight")?.let { Marshal.uint(it, "birthHeight") }
        Marshal.hex(manager.createWallet(mnemonic, name = name, birthHeight = birthHeight).walletId)
    }

    /** `PlatformWalletManager.removeWallet(walletId)`. */
    override fun deleteWallet(managerId: String, walletId: String, promise: Promise) = call(promise) {
        manager(managerId).removeWallet(walletIdBytes(walletId))
        null
    }

    /** The wallet's rows of `DashDatabase.identityDao().observeByWallet(walletId)`, their current value. */
    override fun walletIdentityIds(managerId: String, walletId: String, promise: Promise) = call(promise) {
        val rows = entry(managerId).database.identityDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map { Marshal.hex(it.identityId) })
    }

    /** `identityRegistration.discoverIdentities(walletHandle, mnemonicResolverHandle[, startIndex][, gapLimit])`. */
    override fun discoverIdentities(
        managerId: String,
        walletId: String,
        options: ReadableMap,
        promise: Promise,
    ) = call(promise) {
        val entry = entry(managerId)
        val handle = entry.wallet(walletId).handle
        val resolver = entry.manager.mnemonicResolverHandle
        val registration = entry.manager.identityRegistration
        val startIndex = options.optNumber("startIndex")?.let { Marshal.int(it, "startIndex") }
        val gapLimit = options.optNumber("gapLimit")?.let { Marshal.int(it, "gapLimit") }
        // Only what the host passed is passed: an omitted option keeps the
        // Kotlin SDK's default.
        val found = when {
            startIndex != null && gapLimit != null ->
                registration.discoverIdentities(handle, resolver, startIndex = startIndex, gapLimit = gapLimit)
            startIndex != null -> registration.discoverIdentities(handle, resolver, startIndex = startIndex)
            gapLimit != null -> registration.discoverIdentities(handle, resolver, gapLimit = gapLimit)
            else -> registration.discoverIdentities(handle, resolver)
        }
        array(found.map(Marshal::hex))
    }

    // ── Names ──────────────────────────────────────────────────────────

    /** `dashpay.searchDpnsNames(prefix, limit)`, its JSON array as `NativeDpnsSearchResult[]`. */
    override fun searchNames(
        managerId: String,
        walletId: String,
        prefix: String,
        limit: Double,
        promise: Promise,
    ) = call(promise) {
        val json = entry(managerId).wallet(walletId).dashpay.searchDpnsNames(prefix, Marshal.int(limit, "limit"))
            ?: throw BridgeException("searchDpnsNames returned no result")
        array(Results.searchResults(json))
    }

    // ── Profiles ───────────────────────────────────────────────────────

    /** `dashpay.getProfile(identityId)`; `null` when it returns none, also for an identity the wallet does not hold. */
    override fun getOwnProfile(managerId: String, walletId: String, identityId: String, promise: Promise) =
        call(promise) {
            entry(managerId).wallet(walletId).dashpay.getProfile(identityIdBytes(identityId, "identityId"))
                ?.let { map(Results.profile(it)) }
        }

    /** `dashpay.getContactProfile(ownerIdentityId, contactIdentityId)`. */
    override fun getContactProfile(
        managerId: String,
        walletId: String,
        ownerIdentityId: String,
        contactIdentityId: String,
        promise: Promise,
    ) = call(promise) {
        entry(managerId).wallet(walletId).dashpay.getContactProfile(
            identityIdBytes(ownerIdentityId, "ownerIdentityId"),
            identityIdBytes(contactIdentityId, "contactIdentityId"),
        )?.let { map(Results.profile(it)) }
    }

    /** `DashPayPaymentAddresses.string(kind, bytes, network)`. */
    override fun paymentAddressString(kind: String, bytes: String, network: String, promise: Promise) =
        call(promise) {
            val addressKind = when (kind) {
                "core" -> DashPayPaymentAddressKind.CORE
                "platform" -> DashPayPaymentAddressKind.PLATFORM
                "shielded" -> DashPayPaymentAddressKind.SHIELDED
                else -> throw BridgeException("kind must be 'core', 'platform' or 'shielded', got '$kind'")
            }
            // The stored length depends on the kind (21 or 33 bytes for a
            // Platform address); Rust reads it and answers null otherwise.
            DashPayPaymentAddresses.string(addressKind, Marshal.bytes(bytes, "bytes"), OpenOptions.network(network))
        }

    // ── Shielded pool ──────────────────────────────────────────────────

    /** `PlatformWalletManager.bindShielded(walletId, accounts)`. */
    override fun bindShielded(managerId: String, walletId: String, accounts: ReadableArray, promise: Promise) =
        call(promise) {
            manager(managerId).bindShielded(walletIdBytes(walletId), accounts.ints("accounts"))
            null
        }

    /** `PlatformWalletManager.startShieldedSync()`. */
    override fun startShieldedSync(managerId: String, promise: Promise) = call(promise) {
        manager(managerId).startShieldedSync()
        null
    }

    /** `PlatformWalletManager.stopShieldedSync()`. */
    override fun stopShieldedSync(managerId: String, promise: Promise) = call(promise) {
        manager(managerId).stopShieldedSync()
        null
    }

    /** `PlatformWalletManager.setShieldedSyncInterval(seconds)`. */
    override fun setShieldedSyncInterval(managerId: String, seconds: String, promise: Promise) = call(promise) {
        manager(managerId).setShieldedSyncInterval(Marshal.long(seconds, "seconds"))
        null
    }

    /** `PlatformWalletManager.syncShieldedNow()`. */
    override fun syncShieldedNow(managerId: String, promise: Promise) = call(promise) {
        manager(managerId).syncShieldedNow()
        null
    }

    /** `PlatformWalletManager.shieldedBalances.value[walletIdHex]`; `null` before Rust announced one. */
    override fun shieldedBalance(managerId: String, walletId: String, promise: Promise) = call(promise) {
        val key = Marshal.hex(walletIdBytes(walletId))
        manager(managerId).shieldedBalances.value[key]?.let { map(Results.shieldedBalanceUpdate(it)) }
    }

    /** The wallet's rows of `DashDatabase.shieldedDao().observeActivityByWallet(walletId)`, their current value, in the DAO's order. */
    override fun shieldedActivity(managerId: String, walletId: String, promise: Promise) = call(promise) {
        val rows = entry(managerId).database.shieldedDao().observeActivityByWallet(walletIdBytes(walletId)).first()
        array(rows.map(Results::shieldedActivity))
    }

    /** `PlatformWalletManager.shieldedDefaultAddress(walletId, account)`. */
    override fun shieldedDefaultAddress(managerId: String, walletId: String, account: Double, promise: Promise) =
        call(promise) {
            manager(managerId).shieldedDefaultAddress(walletIdBytes(walletId), Marshal.int(account, "account"))
                ?.let(Marshal::hex)
        }

    /** `PlatformWalletManager.prepareShieldedIdentityAddress(walletId, identityId)`. */
    override fun prepareShieldedIdentityAddress(
        managerId: String,
        walletId: String,
        identityId: String,
        promise: Promise,
    ) = call(promise) {
        Marshal.hex(
            manager(managerId).prepareShieldedIdentityAddress(
                walletIdBytes(walletId),
                identityIdBytes(identityId, "identityId"),
            ),
        )
    }

    /** `PlatformWalletManager.shieldedIdentityBalance(walletId, identityId)`. */
    override fun shieldedIdentityBalance(
        managerId: String,
        walletId: String,
        identityId: String,
        promise: Promise,
    ) = call(promise) {
        val balance = manager(managerId).shieldedIdentityBalance(
            walletIdBytes(walletId),
            identityIdBytes(identityId, "identityId"),
        )
        map(Results.identityBalance(balance))
    }

    /** `PlatformWalletManager.parseShieldedTipAmount(text)`. */
    override fun parseShieldedTipAmount(managerId: String, text: String, promise: Promise) = call(promise) {
        Marshal.decimal(manager(managerId).parseShieldedTipAmount(text))
    }

    /** `PlatformWalletManager.reviewShieldedTip(walletId, username, contactIdentityId)`. */
    override fun reviewShieldedTip(
        managerId: String,
        walletId: String,
        username: String,
        contactIdentityId: String?,
        promise: Promise,
    ) = call(promise) {
        val review = manager(managerId).reviewShieldedTip(
            walletIdBytes(walletId),
            username,
            contactIdentityId?.let { identityIdBytes(it, "contactIdentityId") },
        )
        map(Results.tipReview(review))
    }

    /** `PlatformWalletManager.sendShieldedTip(walletId, source, username, expectedRecipient, amount, memo, contactIdentityId)`. */
    override fun sendShieldedTip(managerId: String, args: ReadableMap, promise: Promise) = call(promise) {
        val manager = manager(managerId)
        val source = args.map("source")
        val tipSource = when (val kind = source.string("kind")) {
            "identity" -> ShieldedTipSource.Identity(identityIdBytes(source.string("identityId"), "source.identityId"))
            "account" -> ShieldedTipSource.Account(Marshal.int(source.number("account"), "source.account"))
            else -> throw BridgeException("source.kind must be 'identity' or 'account', got '$kind'")
        }
        val expected = args.map("expectedRecipient")
        manager.sendShieldedTip(
            walletId = walletIdBytes(args.string("walletId")),
            source = tipSource,
            username = args.string("username"),
            expectedRecipient = ShieldedTipRecipient(
                identityId = identityIdBytes(expected.string("identityId"), "expectedRecipient.identityId"),
                address = shieldedAddressBytes(expected.string("address"), "expectedRecipient.address"),
            ),
            amount = Marshal.long(args.string("amount"), "amount"),
            memo = args.optString("memo"),
            contactIdentityId = args.optString("contactIdentityId")?.let { identityIdBytes(it, "contactIdentityId") },
        )
        null
    }

    /** `PlatformWalletManager.shieldedTransfer(walletId, recipientRaw43, amount, account, memo)`. */
    override fun shieldedTransfer(managerId: String, args: ReadableMap, promise: Promise) = call(promise) {
        manager(managerId).shieldedTransfer(
            walletId = walletIdBytes(args.string("walletId")),
            recipientRaw43 = shieldedAddressBytes(args.string("recipient"), "recipient"),
            amount = Marshal.long(args.string("amount"), "amount"),
            account = Marshal.int(args.number("account"), "account"),
            memo = args.optString("memo"),
        )
        null
    }

    /** `PlatformWalletManager.shieldedShield(walletId, amount, shieldedAccount, paymentAccount)`. */
    override fun shieldFromPlatformAddress(managerId: String, args: ReadableMap, promise: Promise) = call(promise) {
        manager(managerId).shieldedShield(
            walletId = walletIdBytes(args.string("walletId")),
            amount = Marshal.long(args.string("amount"), "amount"),
            shieldedAccount = Marshal.int(args.number("shieldedAccount"), "shieldedAccount"),
            paymentAccount = Marshal.int(args.number("paymentAccount"), "paymentAccount"),
        )
        null
    }

    /** `PlatformWalletManager.shieldedShieldFromIdentity(walletId, identityId, amount, shieldedAccount)`. */
    override fun shieldFromIdentity(managerId: String, args: ReadableMap, promise: Promise) = call(promise) {
        val balance = manager(managerId).shieldedShieldFromIdentity(
            walletId = walletIdBytes(args.string("walletId")),
            identityId = identityIdBytes(args.string("identityId"), "identityId"),
            amount = Marshal.long(args.string("amount"), "amount"),
            shieldedAccount = Marshal.int(args.number("shieldedAccount"), "shieldedAccount"),
        )
        Marshal.decimal(balance)
    }

    // ── DashPay sync ───────────────────────────────────────────────────

    /** `PlatformWalletManager.startDashPaySync()`. The module never starts it by itself. */
    override fun startDashPaySync(managerId: String, promise: Promise) = call(promise) {
        manager(managerId).startDashPaySync()
        null
    }

    /** `PlatformWalletManager.stopDashPaySync()`. */
    override fun stopDashPaySync(managerId: String, promise: Promise) = call(promise) {
        manager(managerId).stopDashPaySync()
        null
    }

    /** `PlatformWalletManager.setDashPaySyncInterval(seconds)`. */
    override fun setDashPaySyncInterval(managerId: String, seconds: String, promise: Promise) = call(promise) {
        manager(managerId).setDashPaySyncInterval(Marshal.long(seconds, "seconds"))
        null
    }

    /** `PlatformWalletManager.dashPaySyncNow()`. */
    override fun dashPaySyncNow(managerId: String, promise: Promise) = call(promise) {
        map(Results.dashPaySyncSummary(manager(managerId).dashPaySyncNow()))
    }

    // ── Contacts ───────────────────────────────────────────────────────

    /** `dashpay.sendContactRequest(sender, recipient, signerHandle, mnemonicResolverHandle, accountLabel, autoAcceptProof)`. */
    override fun sendContactRequest(managerId: String, walletId: String, args: ReadableMap, promise: Promise) =
        call(promise) {
            val entry = entry(managerId)
            entry.wallet(walletId).dashpay.sendContactRequest(
                senderIdentityId = identityIdBytes(args.string("senderId"), "senderId"),
                recipientIdentityId = identityIdBytes(args.string("recipientId"), "recipientId"),
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
                accountLabel = args.optString("accountLabel"),
                autoAcceptProof = args.optString("autoAcceptProof")?.let { Marshal.bytes(it, "autoAcceptProof") },
            ).close()
            null
        }

    /** `PlatformWalletManager.sendPrivateContactRequest(walletId, sender, recipient, accountLabel, autoAcceptProof, account)`. */
    override fun sendPrivateContactRequest(
        managerId: String,
        walletId: String,
        args: ReadableMap,
        promise: Promise,
    ) = call(promise) {
        manager(managerId).sendPrivateContactRequest(
            walletId = walletIdBytes(walletId),
            senderIdentityId = identityIdBytes(args.string("senderId"), "senderId"),
            recipientIdentityId = identityIdBytes(args.string("recipientId"), "recipientId"),
            accountLabel = args.optString("accountLabel"),
            autoAcceptProof = args.optString("autoAcceptProof")?.let { Marshal.bytes(it, "autoAcceptProof") },
            account = Marshal.int(args.number("account"), "account"),
        ).close()
        null
    }

    /** `dashpay.syncContactRequests()`. */
    override fun syncContactRequests(managerId: String, walletId: String, promise: Promise) = call(promise) {
        entry(managerId).wallet(walletId).dashpay.syncContactRequests()
        null
    }

    /** `dashpay.syncPrivateContactRequests(mnemonicResolverHandle[, maxPages])`. */
    override fun syncPrivateContactRequests(
        managerId: String,
        walletId: String,
        maxPages: Double?,
        promise: Promise,
    ) = call(promise) {
        val entry = entry(managerId)
        val dashpay = entry.wallet(walletId).dashpay
        val resolver = entry.manager.mnemonicResolverHandle
        val result = if (maxPages == null) {
            dashpay.syncPrivateContactRequests(resolver)
        } else {
            dashpay.syncPrivateContactRequests(resolver, Marshal.int(maxPages, "maxPages"))
        }
        map(Results.privateContactSync(result))
    }

    /** `dashpay.contacts(identityId)`; empty lists for an identity the wallet does not hold. */
    override fun contactLists(managerId: String, walletId: String, identityId: String, promise: Promise) =
        call(promise) {
            val contacts = entry(managerId).wallet(walletId).dashpay.contacts(identityIdBytes(identityId, "identityId"))
            map(Results.contactLists(contacts))
        }

    /**
     * `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
     * `PlatformWalletManager.acceptContactRequestReplyingInKind(walletId, request, account)`.
     * When the wallet's local state holds no such request there is nothing
     * to accept: a `bridge` rejection, as KotlinExampleApp's accept returns
     * false for it.
     */
    override fun acceptContactRequest(
        managerId: String,
        walletId: String,
        ourIdentityId: String,
        senderIdentityId: String,
        account: Double,
        promise: Promise,
    ) = call(promise) {
        val entry = entry(managerId)
        val wallet = entry.wallet(walletId)
        val accountNumber = Marshal.int(account, "account")
        val request = wallet.dashpay.incomingContactRequest(
            identityIdBytes(ourIdentityId, "ourIdentityId"),
            identityIdBytes(senderIdentityId, "senderIdentityId"),
        ) ?: throw BridgeException(
            "The wallet holds no incoming contact request from $senderIdentityId to $ourIdentityId; " +
                "sync contact requests first",
        )
        request.use {
            entry.manager.acceptContactRequestReplyingInKind(wallet.walletId, it, accountNumber).close()
        }
        null
    }

    /** `dashpay.privateContact(ourIdentityId, contactId)`. */
    override fun privateContact(
        managerId: String,
        walletId: String,
        ourIdentityId: String,
        contactIdentityId: String,
        promise: Promise,
    ) = call(promise) {
        entry(managerId).wallet(walletId).dashpay.privateContact(
            identityIdBytes(ourIdentityId, "ourIdentityId"),
            identityIdBytes(contactIdentityId, "contactIdentityId"),
        )?.let { map(Results.privateContact(it)) }
    }

    // ── Calls whose Kotlin SDK side this version does not have ─────────
    //
    // The Kotlin SDK this module builds against has none of these three
    // calls; dashpay/platform#7149 adds them. Until a Kotlin SDK with them
    // is released, each rejects with a `bridge` error. Once it is, forward:
    //
    // - resolveName: `wallet(walletId).dashpay.resolveDpnsName(name): ByteArray?`,
    //   resolving its hex, or null for an unregistered name.
    // - fetchProfile: `manager.fetchDashPayProfile(identityId): String?`, the
    //   same JSON as `getProfile`, through `Results.profile`; null when the
    //   identity has no profile.
    // - reserveContactPaymentAddress:
    //   `wallet(walletId).dashpay.reservePaymentAddress(fromIdentityId, toContactIdentityId, manager.mnemonicResolverHandle): String`.

    override fun resolveName(managerId: String, walletId: String, name: String, promise: Promise) =
        notInThisKotlinSdk(promise, "resolveName", "Dashpay.resolveDpnsName")

    override fun fetchProfile(managerId: String, identityId: String, promise: Promise) =
        notInThisKotlinSdk(promise, "fetchProfile", "PlatformWalletManager.fetchDashPayProfile")

    override fun reserveContactPaymentAddress(
        managerId: String,
        walletId: String,
        fromIdentityId: String,
        toContactIdentityId: String,
        promise: Promise,
    ) = notInThisKotlinSdk(promise, "reserveContactPaymentAddress", "Dashpay.reservePaymentAddress")

    private fun notInThisKotlinSdk(promise: Promise, method: String, sdkCall: String) = call(promise) {
        throw BridgeException("$method is not available: the Kotlin SDK of this version has no $sdkCall")
    }

    // ── Plumbing ───────────────────────────────────────────────────────

    /**
     * Runs [block] on the module's scope and settles [promise] with what it
     * returns (already a React Native value: a string, a number, a boolean,
     * a `WritableMap`, a `WritableArray` or `null`) or with the [ErrorInfo]
     * of what it throws. Nothing escapes: a host app never crashes on the
     * glue.
     */
    private fun call(promise: Promise, block: suspend () -> Any?) {
        val settled = AtomicBoolean(false)
        fun settle(action: () -> Unit) {
            if (!settled.compareAndSet(false, true)) return
            try {
                action()
            } catch (failure: Throwable) {
                Log.w(TAG, "Could not settle a promise", failure)
            }
        }
        try {
            val job = scope.launch {
                val result = try {
                    block()
                } catch (error: Throwable) {
                    settle { reject(promise, error) }
                    return@launch
                }
                settle { promise.resolve(result) }
            }
            // A call made after teardown never starts: its job ends cancelled.
            job.invokeOnCompletion { cause -> if (cause != null) settle { reject(promise, cause) } }
        } catch (error: Throwable) {
            settle { reject(promise, error) }
        }
    }

    private fun reject(promise: Promise, error: Throwable) {
        val info = ErrorInfo.of(error)
        promise.reject(ErrorInfo.NATIVE_ERROR_CODE, info.message, Arguments.makeNativeMap(info.toMap()))
    }

    private fun entry(managerId: String): ManagerEntry = ManagerRegistry.get(managerId)

    private fun manager(managerId: String) = entry(managerId).manager

    private fun map(value: Map<String, Any?>) = Arguments.makeNativeMap(value)

    private fun array(value: List<Any?>) = Arguments.makeNativeArray(value)

    private fun walletIdBytes(hex: String) = Marshal.bytes(hex, "walletId", ByteLength.WALLET_ID)

    private fun identityIdBytes(hex: String, field: String) = Marshal.bytes(hex, field, ByteLength.IDENTITY_ID)

    private fun shieldedAddressBytes(hex: String, field: String) =
        Marshal.bytes(hex, field, ByteLength.SHIELDED_ADDRESS)

    companion object {
        const val NAME = NativeDashSdkSpec.NAME
        private const val TAG = "DashSdkReactNative"
    }
}
