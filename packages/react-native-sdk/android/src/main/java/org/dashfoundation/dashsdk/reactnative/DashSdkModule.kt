package org.dashfoundation.dashsdk.reactnative

import android.util.Log
import com.facebook.react.bridge.Arguments
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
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
 *
 * Arguments. React Native's converter (`convertJSIArgsToJNIArgs` in
 * `JavaTurboModule.cpp`) throws a JavaScript error, before this module is
 * called, for a value of another JavaScript type than the parameter's; but it
 * passes JavaScript `null` and `undefined` as `null` for every object-typed
 * parameter, `String`, `ReadableMap` and `ReadableArray` included. So every
 * such parameter is nullable here and checked inside the call
 * ([Marshal.present]), where a `null` becomes a `bridge` error naming the
 * argument. Object arguments are read field by field with [Args].
 */
class DashSdkModule(reactContext: ReactApplicationContext) :
    NativeDashSdkSpec(reactContext),
    ManagerOwner {

    private val registry = KotlinSdkBackend.registry(reactContext)

    private val events = EventGate(
        convert = { event: Map<String, Any?> -> Arguments.makeNativeMap(event) },
        deliver = { map -> emitOnEvent(map) },
        report = ::logFailure,
    )

    override val isTornDown: Boolean get() = events.isClosed

    private val scope = CoroutineScope(
        SupervisorJob() + Dispatchers.IO + CoroutineExceptionHandler { _, error ->
            logFailure("Unexpected failure in a module call", error)
        },
    )

    override fun emit(event: Map<String, Any?>) = events.emit(event)

    /**
     * Stops events first: React Native frees the emitter's native side right
     * after this returns ([EventGate]). Then marks every manager this module
     * opened as closing and closes them in the background, and cancels the
     * calls in flight, whose promises reject.
     */
    override fun invalidate() {
        events.close()
        registry.closeAllOwnedBy(this)
        scope.cancel()
        super.invalidate()
    }

    // ── Setup ──────────────────────────────────────────────────────────

    /** `Sdk.create(config[, contextProvider])`, `DashDatabase.create`, the process's `WalletStorage`, `PlatformWalletManager(...)`. */
    override fun openManager(options: ReadableMap?, promise: Promise) = call(promise) {
        val args = Args.of(options, "options")
        val open = OpenOptions.of(
            network = args.string("network"),
            contextProvider = args.optString("contextProvider"),
            androidKeySecurityPolicy = args.optString("androidKeySecurityPolicy"),
        )
        registry.open(open, this)
    }

    /** `PlatformWalletManager.closeSuspending()`, then `Sdk.closeSuspending()`. */
    override fun closeManager(managerId: String?, promise: Promise) = call(promise) {
        registry.close(Marshal.present(managerId, "managerId"))
        null
    }

    /** `PlatformWalletManager.configureShielded(dbPath)`. */
    override fun configureShielded(managerId: String?, dbPath: String?, promise: Promise) = call(promise) {
        manager(managerId).configureShielded(Marshal.present(dbPath, "dbPath"))
        null
    }

    /** `PlatformWalletManager.loadPersistedWallets()`. */
    override fun loadWallets(managerId: String?, promise: Promise) = call(promise) {
        array(manager(managerId).loadPersistedWallets().map { Marshal.hex(it.walletId) })
    }

    /**
     * `PlatformWalletManager.createWallet(mnemonic, name, birthHeight = ..., mnemonicStorage = ...)`,
     * which stores the mnemonic or, for `hostHeld`, holds it in memory.
     */
    override fun createWallet(managerId: String?, options: ReadableMap?, promise: Promise) = call(promise) {
        val manager = manager(managerId)
        val args = Args.of(options, "options")
        val mnemonic = args.string("mnemonic")
        val name = args.optString("name")
        val birthHeight = args.optNumber("birthHeight")?.let { Marshal.uint(it, "options.birthHeight") }
        val mnemonicStorage = Marshal.mnemonicStorage(args.optString("mnemonicStorage"), "options.mnemonicStorage")
        Marshal.hex(
            manager.createWallet(
                mnemonic,
                name = name,
                birthHeight = birthHeight,
                mnemonicStorage = mnemonicStorage,
            ).walletId,
        )
    }

    /** `PlatformWalletManager.removeWallet(walletId)`. */
    override fun deleteWallet(managerId: String?, walletId: String?, promise: Promise) = call(promise) {
        manager(managerId).removeWallet(walletIdBytes(walletId))
        null
    }

    /** `PlatformWalletManager.unlockWalletWithMnemonic(wallet, mnemonic)`. */
    override fun unlockWallet(managerId: String?, walletId: String?, mnemonic: String?, promise: Promise) =
        call(promise) {
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            entry.manager.unlockWalletWithMnemonic(wallet, Marshal.present(mnemonic, "mnemonic"))
            null
        }

    /** `PlatformWalletManager.lockWallet(walletId)`, for a wallet loaded in this manager. */
    override fun lockWallet(managerId: String?, walletId: String?, promise: Promise) = call(promise) {
        val entry = entry(managerId)
        entry.manager.lockWallet(entry.wallet(walletIdBytes(walletId)).walletId)
        null
    }

    /** The wallet's rows of `DashDatabase.identityDao().observeByWallet(walletId)`, their current value. */
    override fun walletIdentityIds(managerId: String?, walletId: String?, promise: Promise) = call(promise) {
        val rows = entry(managerId).database.identityDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map { Marshal.hex(it.identityId) })
    }

    /** `identityRegistration.discoverIdentities(walletHandle, mnemonicResolverHandle[, startIndex][, gapLimit])`. */
    override fun discoverIdentities(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = call(promise) {
        val entry = entry(managerId)
        val handle = entry.wallet(walletIdBytes(walletId)).handle
        val resolver = entry.manager.mnemonicResolverHandle
        val registration = entry.manager.identityRegistration
        val args = Args.of(options, "options")
        val startIndex = args.optCount("startIndex")
        val gapLimit = args.optCount("gapLimit")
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
        managerId: String?,
        walletId: String?,
        prefix: String?,
        limit: Double?,
        promise: Promise,
    ) = call(promise) {
        val dashpay = wallet(managerId, walletId).dashpay
        val json = dashpay.searchDpnsNames(Marshal.present(prefix, "prefix"), Marshal.count(limit, "limit"))
            ?: throw BridgeException("searchDpnsNames returned no result")
        array(Results.searchResults(json))
    }

    /** `dashpay.resolveDpnsName(name)`, the identity id as hex; `null` for an unregistered name. */
    override fun resolveName(managerId: String?, walletId: String?, name: String?, promise: Promise) =
        call(promise) {
            wallet(managerId, walletId).dashpay.resolveDpnsName(Marshal.present(name, "name"))
                ?.let(Marshal::hex)
        }

    // ── Profiles ───────────────────────────────────────────────────────

    /** `dashpay.getProfile(identityId)`; `null` when it returns none, also for an identity the wallet does not hold. */
    override fun getOwnProfile(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        call(promise) {
            wallet(managerId, walletId).dashpay.getProfile(identityIdBytes(identityId, "identityId"))
                ?.let { map(Results.profile(it)) }
        }

    /** `dashpay.getContactProfile(ownerIdentityId, contactIdentityId)`. */
    override fun getContactProfile(
        managerId: String?,
        walletId: String?,
        ownerIdentityId: String?,
        contactIdentityId: String?,
        promise: Promise,
    ) = call(promise) {
        wallet(managerId, walletId).dashpay.getContactProfile(
            identityIdBytes(ownerIdentityId, "ownerIdentityId"),
            identityIdBytes(contactIdentityId, "contactIdentityId"),
        )?.let { map(Results.profile(it)) }
    }

    /** `PlatformWalletManager.fetchDashPayProfile(identityId)`, the same JSON as `getProfile`; `null` when there is no usable profile. */
    override fun fetchProfile(managerId: String?, identityId: String?, promise: Promise) = call(promise) {
        manager(managerId).fetchDashPayProfile(identityIdBytes(identityId, "identityId"))
            ?.let { map(Results.profile(it)) }
    }

    /** `DashPayPaymentAddresses.string(kind, bytes, network)`. */
    override fun paymentAddressString(kind: String?, bytes: String?, network: String?, promise: Promise) =
        call(promise) {
            val addressKind = when (Marshal.present(kind, "kind")) {
                "core" -> DashPayPaymentAddressKind.CORE
                "platform" -> DashPayPaymentAddressKind.PLATFORM
                "shielded" -> DashPayPaymentAddressKind.SHIELDED
                else -> throw BridgeException("kind must be 'core', 'platform' or 'shielded'")
            }
            // The stored length depends on the kind (21 or 33 bytes for a
            // Platform address); Rust reads it and answers null otherwise.
            DashPayPaymentAddresses.string(
                addressKind,
                Marshal.bytes(Marshal.present(bytes, "bytes"), "bytes"),
                OpenOptions.network(Marshal.present(network, "network"), "network"),
            )
        }

    // ── Shielded pool ──────────────────────────────────────────────────

    /** `PlatformWalletManager.bindShielded(walletId, accounts)`. */
    override fun bindShielded(managerId: String?, walletId: String?, accounts: ReadableArray?, promise: Promise) =
        call(promise) {
            manager(managerId).bindShielded(walletIdBytes(walletId), counts(accounts, "accounts"))
            null
        }

    /** `PlatformWalletManager.startShieldedSync()`. */
    override fun startShieldedSync(managerId: String?, promise: Promise) = call(promise) {
        manager(managerId).startShieldedSync()
        null
    }

    /** `PlatformWalletManager.stopShieldedSync()`. */
    override fun stopShieldedSync(managerId: String?, promise: Promise) = call(promise) {
        manager(managerId).stopShieldedSync()
        null
    }

    /** `PlatformWalletManager.setShieldedSyncInterval(seconds)`. */
    override fun setShieldedSyncInterval(managerId: String?, seconds: String?, promise: Promise) = call(promise) {
        manager(managerId).setShieldedSyncInterval(Marshal.long(Marshal.present(seconds, "seconds"), "seconds"))
        null
    }

    /** `PlatformWalletManager.syncShieldedNow()`. */
    override fun syncShieldedNow(managerId: String?, promise: Promise) = call(promise) {
        manager(managerId).syncShieldedNow()
        null
    }

    /** `PlatformWalletManager.shieldedBalances.value[walletIdHex]`; `null` before Rust announced one. */
    override fun shieldedBalance(managerId: String?, walletId: String?, promise: Promise) = call(promise) {
        val key = Marshal.hex(walletIdBytes(walletId))
        manager(managerId).shieldedBalances.value[key]?.let { map(Results.shieldedBalanceUpdate(it)) }
    }

    /** The wallet's rows of `DashDatabase.shieldedDao().observeActivityByWallet(walletId)`, their current value, in the DAO's order. */
    override fun shieldedActivity(managerId: String?, walletId: String?, promise: Promise) = call(promise) {
        val rows = entry(managerId).database.shieldedDao().observeActivityByWallet(walletIdBytes(walletId)).first()
        array(rows.map(Results::shieldedActivity))
    }

    /** `PlatformWalletManager.shieldedDefaultAddress(walletId, account)`. */
    override fun shieldedDefaultAddress(managerId: String?, walletId: String?, account: Double?, promise: Promise) =
        call(promise) {
            manager(managerId).shieldedDefaultAddress(walletIdBytes(walletId), Marshal.count(account, "account"))
                ?.let(Marshal::hex)
        }

    /** `PlatformWalletManager.prepareShieldedIdentityAddress(walletId, identityId)`. */
    override fun prepareShieldedIdentityAddress(
        managerId: String?,
        walletId: String?,
        identityId: String?,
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
        managerId: String?,
        walletId: String?,
        identityId: String?,
        promise: Promise,
    ) = call(promise) {
        val balance = manager(managerId).shieldedIdentityBalance(
            walletIdBytes(walletId),
            identityIdBytes(identityId, "identityId"),
        )
        map(Results.identityBalance(balance))
    }

    /** `PlatformWalletManager.parseShieldedTipAmount(text)`. */
    override fun parseShieldedTipAmount(managerId: String?, text: String?, promise: Promise) = call(promise) {
        Marshal.decimal(manager(managerId).parseShieldedTipAmount(Marshal.present(text, "text")))
    }

    /** `PlatformWalletManager.reviewShieldedTip(walletId, username, contactIdentityId)`. */
    override fun reviewShieldedTip(
        managerId: String?,
        walletId: String?,
        username: String?,
        contactIdentityId: String?,
        promise: Promise,
    ) = call(promise) {
        val review = manager(managerId).reviewShieldedTip(
            walletIdBytes(walletId),
            Marshal.present(username, "username"),
            contactIdentityId?.let { Marshal.bytes(it, "contactIdentityId", ByteLength.IDENTITY_ID) },
        )
        map(Results.tipReview(review))
    }

    /** `PlatformWalletManager.sendShieldedTip(walletId, source, username, expectedRecipient, amount, memo, contactIdentityId)`. */
    override fun sendShieldedTip(managerId: String?, args: ReadableMap?, promise: Promise) = call(promise) {
        val manager = manager(managerId)
        val tip = Args.of(args, "args")
        val source = tip.obj("source")
        val tipSource = when (source.string("kind")) {
            "identity" -> ShieldedTipSource.Identity(source.hex("identityId", ByteLength.IDENTITY_ID))
            "account" -> ShieldedTipSource.Account(source.count("account"))
            else -> throw BridgeException("args.source.kind must be 'identity' or 'account'")
        }
        val expected = tip.obj("expectedRecipient")
        manager.sendShieldedTip(
            walletId = tip.hex("walletId", ByteLength.WALLET_ID),
            source = tipSource,
            username = tip.string("username"),
            expectedRecipient = ShieldedTipRecipient(
                identityId = expected.hex("identityId", ByteLength.IDENTITY_ID),
                address = expected.hex("address", ByteLength.SHIELDED_ADDRESS),
            ),
            amount = tip.decimal("amount"),
            memo = tip.optString("memo"),
            contactIdentityId = tip.optHex("contactIdentityId", ByteLength.IDENTITY_ID),
        )
        null
    }

    /** `PlatformWalletManager.shieldedTransfer(walletId, recipientRaw43, amount, account, memo)`. */
    override fun shieldedTransfer(managerId: String?, args: ReadableMap?, promise: Promise) = call(promise) {
        val manager = manager(managerId)
        val transfer = Args.of(args, "args")
        manager.shieldedTransfer(
            walletId = transfer.hex("walletId", ByteLength.WALLET_ID),
            recipientRaw43 = transfer.hex("recipient", ByteLength.SHIELDED_ADDRESS),
            amount = transfer.decimal("amount"),
            account = transfer.count("account"),
            memo = transfer.optString("memo"),
        )
        null
    }

    /** `PlatformWalletManager.shieldedShield(walletId, amount, shieldedAccount, paymentAccount)`. */
    override fun shieldFromPlatformAddress(managerId: String?, args: ReadableMap?, promise: Promise) = call(promise) {
        val manager = manager(managerId)
        val shield = Args.of(args, "args")
        manager.shieldedShield(
            walletId = shield.hex("walletId", ByteLength.WALLET_ID),
            amount = shield.decimal("amount"),
            shieldedAccount = shield.count("shieldedAccount"),
            paymentAccount = shield.count("paymentAccount"),
        )
        null
    }

    /** `PlatformWalletManager.shieldedShieldFromIdentity(walletId, identityId, amount, shieldedAccount)`. */
    override fun shieldFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) = call(promise) {
        val manager = manager(managerId)
        val shield = Args.of(args, "args")
        val balance = manager.shieldedShieldFromIdentity(
            walletId = shield.hex("walletId", ByteLength.WALLET_ID),
            identityId = shield.hex("identityId", ByteLength.IDENTITY_ID),
            amount = shield.decimal("amount"),
            shieldedAccount = shield.count("shieldedAccount"),
        )
        Marshal.decimal(balance)
    }

    // ── DashPay sync ───────────────────────────────────────────────────

    /** `PlatformWalletManager.startDashPaySync()`. The module never starts it by itself. */
    override fun startDashPaySync(managerId: String?, promise: Promise) = call(promise) {
        manager(managerId).startDashPaySync()
        null
    }

    /** `PlatformWalletManager.stopDashPaySync()`. */
    override fun stopDashPaySync(managerId: String?, promise: Promise) = call(promise) {
        manager(managerId).stopDashPaySync()
        null
    }

    /** `PlatformWalletManager.setDashPaySyncInterval(seconds)`. */
    override fun setDashPaySyncInterval(managerId: String?, seconds: String?, promise: Promise) = call(promise) {
        manager(managerId).setDashPaySyncInterval(Marshal.long(Marshal.present(seconds, "seconds"), "seconds"))
        null
    }

    /** `PlatformWalletManager.dashPaySyncNow()`. */
    override fun dashPaySyncNow(managerId: String?, promise: Promise) = call(promise) {
        map(Results.dashPaySyncSummary(manager(managerId).dashPaySyncNow()))
    }

    // ── Contacts ───────────────────────────────────────────────────────

    /** `dashpay.sendContactRequest(sender, recipient, signerHandle, mnemonicResolverHandle, accountLabel, autoAcceptProof)`. */
    override fun sendContactRequest(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        call(promise) {
            val entry = entry(managerId)
            val dashpay = entry.wallet(walletIdBytes(walletId)).dashpay
            val request = Args.of(args, "args")
            dashpay.sendContactRequest(
                senderIdentityId = request.hex("senderId", ByteLength.IDENTITY_ID),
                recipientIdentityId = request.hex("recipientId", ByteLength.IDENTITY_ID),
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
                accountLabel = request.optString("accountLabel"),
                autoAcceptProof = request.optBytes("autoAcceptProof"),
            ).close()
            null
        }

    /** `PlatformWalletManager.sendPrivateContactRequest(walletId, sender, recipient, accountLabel, autoAcceptProof, account)`. */
    override fun sendPrivateContactRequest(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = call(promise) {
        val manager = manager(managerId)
        val request = Args.of(args, "args")
        manager.sendPrivateContactRequest(
            walletId = walletIdBytes(walletId),
            senderIdentityId = request.hex("senderId", ByteLength.IDENTITY_ID),
            recipientIdentityId = request.hex("recipientId", ByteLength.IDENTITY_ID),
            accountLabel = request.optString("accountLabel"),
            autoAcceptProof = request.optBytes("autoAcceptProof"),
            account = request.count("account"),
        ).close()
        null
    }

    /** `dashpay.syncContactRequests()`. */
    override fun syncContactRequests(managerId: String?, walletId: String?, promise: Promise) = call(promise) {
        wallet(managerId, walletId).dashpay.syncContactRequests()
        null
    }

    /** `dashpay.syncPrivateContactRequests(mnemonicResolverHandle[, maxPages])`; `null` keeps the SDK's default. */
    override fun syncPrivateContactRequests(
        managerId: String?,
        walletId: String?,
        maxPages: Double?,
        promise: Promise,
    ) = call(promise) {
        val entry = entry(managerId)
        val dashpay = entry.wallet(walletIdBytes(walletId)).dashpay
        val resolver = entry.manager.mnemonicResolverHandle
        val result = if (maxPages == null) {
            dashpay.syncPrivateContactRequests(resolver)
        } else {
            dashpay.syncPrivateContactRequests(resolver, Marshal.count(maxPages, "maxPages"))
        }
        map(Results.privateContactSync(result))
    }

    /** `dashpay.contacts(identityId)`; empty lists for an identity the wallet does not hold. */
    override fun contactLists(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        call(promise) {
            val contacts = wallet(managerId, walletId).dashpay.contacts(identityIdBytes(identityId, "identityId"))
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
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        account: Double?,
        promise: Promise,
    ) = call(promise) {
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val accountNumber = Marshal.count(account, "account")
        val request = wallet.dashpay.incomingContactRequest(
            identityIdBytes(ourIdentityId, "ourIdentityId"),
            identityIdBytes(senderIdentityId, "senderIdentityId"),
        ) ?: throw BridgeException(
            "The wallet holds no incoming contact request from senderIdentityId to ourIdentityId; " +
                "sync contact requests first",
        )
        request.use {
            entry.manager.acceptContactRequestReplyingInKind(wallet.walletId, it, accountNumber).close()
        }
        null
    }

    /** `dashpay.reservePaymentAddress(fromIdentityId, toContactIdentityId, mnemonicResolverHandle)`. */
    override fun reserveContactPaymentAddress(
        managerId: String?,
        walletId: String?,
        fromIdentityId: String?,
        toContactIdentityId: String?,
        promise: Promise,
    ) = call(promise) {
        val entry = entry(managerId)
        entry.wallet(walletIdBytes(walletId)).dashpay.reservePaymentAddress(
            fromIdentityId = identityIdBytes(fromIdentityId, "fromIdentityId"),
            toContactIdentityId = identityIdBytes(toContactIdentityId, "toContactIdentityId"),
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
    }

    /** `dashpay.privateContact(ourIdentityId, contactId)`. */
    override fun privateContact(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        contactIdentityId: String?,
        promise: Promise,
    ) = call(promise) {
        wallet(managerId, walletId).dashpay.privateContact(
            identityIdBytes(ourIdentityId, "ourIdentityId"),
            identityIdBytes(contactIdentityId, "contactIdentityId"),
        )?.let { map(Results.privateContact(it)) }
    }

    // ── Plumbing ───────────────────────────────────────────────────────

    /**
     * Runs [block] on the module's scope and settles [promise] with what it
     * returns (already a React Native value: a string, a number, a boolean,
     * a `WritableMap`, a `WritableArray` or `null`) or with the [ErrorInfo]
     * of what it throws. Nothing escapes: a host app never crashes on the
     * glue.
     */
    private fun call(promise: Promise, block: suspend () -> Any?) =
        scope.launchSettlingOnce(PromiseOf(promise), ::logFailure, block)

    /** React Native's promise as a [PromiseTarget]: a rejection carries `DASH_SDK_ERROR` and the [ErrorInfo]. */
    private class PromiseOf(private val promise: Promise) : PromiseTarget {
        override fun resolve(value: Any?) = promise.resolve(value)

        override fun reject(error: Throwable) {
            val info = ErrorInfo.of(error)
            promise.reject(ErrorInfo.NATIVE_ERROR_CODE, info.message, Arguments.makeNativeMap(info.toMap()))
        }
    }

    private fun logFailure(message: String, error: Throwable) {
        Log.w(TAG, message, error)
    }

    private fun entry(managerId: String?): ManagerEntry = registry.get(Marshal.present(managerId, "managerId"))

    private fun manager(managerId: String?) = entry(managerId).manager

    private fun wallet(managerId: String?, walletId: String?) = entry(managerId).wallet(walletIdBytes(walletId))

    private fun map(value: Map<String, Any?>) = Arguments.makeNativeMap(value)

    private fun array(value: List<Any?>) = Arguments.makeNativeArray(value)

    private fun walletIdBytes(hex: String?) =
        Marshal.bytes(Marshal.present(hex, "walletId"), "walletId", ByteLength.WALLET_ID)

    private fun identityIdBytes(hex: String?, field: String) =
        Marshal.bytes(Marshal.present(hex, field), field, ByteLength.IDENTITY_ID)

    companion object {
        const val NAME = NativeDashSdkSpec.NAME
        private const val TAG = "DashSdkReactNative"
    }
}
