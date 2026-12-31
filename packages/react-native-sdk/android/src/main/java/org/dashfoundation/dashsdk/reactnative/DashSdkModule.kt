package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddresses
import org.dashfoundation.dashsdk.wallet.ShieldedTipRecipient
import org.dashfoundation.dashsdk.wallet.ShieldedTipSource
import org.dashfoundation.dashsdk.wallet.shieldedShieldWithP2pqkh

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
 *
 * The plumbing (the coroutine scope, settling promises, looking up managers
 * and wallets) is [ModuleCalls], which every module of the package shares.
 */
class DashSdkModule(reactContext: ReactApplicationContext) :
    NativeDashSdkSpec(reactContext),
    ManagerOwner {

    private val calls = ModuleCalls(reactContext)

    private val events = calls.eventGate { map -> emitOnEvent(map) }

    override val isTornDown: Boolean get() = events.isClosed

    override fun emit(event: Map<String, Any?>) = events.emit(event)

    /**
     * Stops events first: React Native frees the emitter's native side right
     * after this returns ([EventGate]). Then marks every manager this module
     * opened as closing and closes them in the background, and cancels the
     * calls in flight, whose promises reject.
     */
    override fun invalidate() {
        events.close()
        calls.registry.closeAllOwnedBy(this)
        calls.close()
        super.invalidate()
    }

    // ── Setup ──────────────────────────────────────────────────────────

    /**
     * `Sdk.create(config[, contextProvider])`, `DashDatabase.create`, the process's `WalletStorage`,
     * `PlatformWalletManager(...[, storesP2pqkhAddresses])`.
     */
    override fun openManager(options: ReadableMap?, promise: Promise) = call(promise) {
        val args = Args.of(options, "options")
        val open = OpenOptions.of(
            network = args.string("network"),
            contextProvider = args.optString("contextProvider"),
            androidKeySecurityPolicy = args.optString("androidKeySecurityPolicy"),
            storesPostQuantumAddresses = args.optBoolean("storesPostQuantumAddresses"),
            devnet = args.optObj("devnet")?.let { DevnetOptions(it.string("name"), it.optString("quorumUrl")) },
        )
        registry.open(open, this@DashSdkModule)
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
    override fun unlockWalletWithMnemonic(
        managerId: String?,
        walletId: String?,
        mnemonic: String?,
        promise: Promise,
    ) = call(promise) {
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

    /**
     * The wallet's rows of `DashDatabase.shieldedDao().observeActivityByWallet(walletId)`, their current value, in the
     * DAO's order, each with its memo's text from `PlatformWalletManager.shieldedMemoText(memo)`.
     */
    override fun shieldedActivity(managerId: String?, walletId: String?, promise: Promise) = call(promise) {
        val entry = entry(managerId)
        val rows = entry.database.shieldedDao().observeActivityByWallet(walletIdBytes(walletId)).first()
        array(rows.map { row -> Results.shieldedActivity(row, entry.manager.shieldedMemoText(row.memo)) })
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

    /** `PlatformWalletManager.receivedShieldedPayments(walletId, identityId)`. */
    override fun receivedShieldedPayments(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        promise: Promise,
    ) = call(promise) {
        val received = manager(managerId).receivedShieldedPayments(
            walletIdBytes(walletId),
            identityIdBytes(identityId, "identityId"),
        )
        map(Results.receivedPayments(received))
    }

    /** `PlatformWalletManager.parseShieldedTipAmount(text)`. */
    override fun parseShieldedTipAmount(managerId: String?, text: String?, promise: Promise) = call(promise) {
        Marshal.decimal(manager(managerId).parseShieldedTipAmount(Marshal.present(text, "text")))
    }

    /** `PlatformWalletManager.reviewShieldedTip(walletId, source, username, contactIdentityId)`. */
    override fun reviewShieldedTip(
        managerId: String?,
        walletId: String?,
        source: ReadableMap?,
        username: String?,
        contactIdentityId: String?,
        promise: Promise,
    ) = call(promise) {
        val review = manager(managerId).reviewShieldedTip(
            walletIdBytes(walletId),
            tipSource(Args.of(source, "source"), "source"),
            Marshal.present(username, "username"),
            contactIdentityId?.let { Marshal.bytes(it, "contactIdentityId", ByteLength.IDENTITY_ID) },
        )
        map(Results.tipReview(review))
    }

    /** `PlatformWalletManager.sendShieldedTip(walletId, source, username, expectedRecipient, amount, memo, contactIdentityId)`. */
    override fun sendShieldedTip(managerId: String?, args: ReadableMap?, promise: Promise) =
        call(promise) { sendShieldedTip(managerId, args, wantWaitResult = false) }

    /**
     * [sendShieldedTip] with `PlatformWalletManager.sendShieldedTipWithWaitResult`: the `WalletWriteEvidenceResult`
     * alone, as the plain form returns nothing.
     */
    override fun sendShieldedTipWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        call(promise) { sendShieldedTip(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.sendShieldedTip(managerId: String?, args: ReadableMap?, wantWaitResult: Boolean): Any? {
        val manager = manager(managerId)
        val tip = Args.of(args, "args")
        val expected = tip.obj("expectedRecipient")
        val walletId = tip.hex("walletId", ByteLength.WALLET_ID)
        val source = tipSource(tip.obj("source"), "args.source")
        val username = tip.string("username")
        val recipient = ShieldedTipRecipient(
            identityId = expected.hex("identityId", ByteLength.IDENTITY_ID),
            address = expected.hex("address", ByteLength.SHIELDED_ADDRESS),
        )
        val amount = tip.decimal("amount")
        val memo = tip.optString("memo")
        val contact = tip.optHex("contactIdentityId", ByteLength.IDENTITY_ID)
        if (!wantWaitResult) {
            manager.sendShieldedTip(
                walletId = walletId,
                source = source,
                username = username,
                expectedRecipient = recipient,
                amount = amount,
                memo = memo,
                contactIdentityId = contact,
            )
            return null
        }
        val evidence = manager.sendShieldedTipWithWaitResult(
            walletId = walletId,
            source = source,
            username = username,
            expectedRecipient = recipient,
            amount = amount,
            memo = memo,
            contactIdentityId = contact,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `ShieldedTipSource`, from its tag and the field that tag carries. */
    private fun tipSource(source: Args, name: String): ShieldedTipSource = when (source.string("kind")) {
        "identity" -> ShieldedTipSource.Identity(source.hex("identityId", ByteLength.IDENTITY_ID))
        "account" -> ShieldedTipSource.Account(source.count("account"))
        else -> throw BridgeException("$name.kind must be 'identity' or 'account'")
    }

    /** `PlatformWalletManager.shieldedTransfer(walletId, recipientRaw43, amount, account, memo)`. */
    override fun shieldedTransfer(managerId: String?, args: ReadableMap?, promise: Promise) =
        call(promise) { shieldedTransfer(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTransfer] with `PlatformWalletManager.shieldedTransferWithWaitResult` (without a plan): the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTransferWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        call(promise) { shieldedTransfer(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTransfer(managerId: String?, args: ReadableMap?, wantWaitResult: Boolean): Any? {
        val manager = manager(managerId)
        val transfer = Args.of(args, "args")
        val walletId = transfer.hex("walletId", ByteLength.WALLET_ID)
        val recipient = transfer.hex("recipient", ByteLength.SHIELDED_ADDRESS)
        val amount = transfer.decimal("amount")
        val account = transfer.count("account")
        val memo = transfer.optString("memo")
        if (!wantWaitResult) {
            manager.shieldedTransfer(
                walletId = walletId,
                recipientRaw43 = recipient,
                amount = amount,
                account = account,
                memo = memo,
            )
            return null
        }
        val evidence = manager.shieldedTransferWithWaitResult(
            walletId = walletId,
            recipientRaw43 = recipient,
            amount = amount,
            account = account,
            memo = memo,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedShieldWithP2pqkh(walletId, amount, shieldedAccount, paymentAccount)`, with no fee limit. */
    override fun shieldFromPlatformAddress(managerId: String?, args: ReadableMap?, promise: Promise) = call(promise) {
        val manager = manager(managerId)
        val shield = Args.of(args, "args")
        manager.shieldedShieldWithP2pqkh(
            walletId = shield.hex("walletId", ByteLength.WALLET_ID),
            amount = shield.decimal("amount"),
            shieldedAccount = shield.count("shieldedAccount"),
            paymentAccount = shield.count("paymentAccount"),
        )
        null
    }

    /** `PlatformWalletManager.shieldedShieldFromIdentity(walletId, identityId, amount, shieldedAccount)`. */
    override fun shieldFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        call(promise) { shieldFromIdentity(managerId, args, wantWaitResult = false) }

    /** [shieldFromIdentity] with `PlatformWalletManager.shieldedShieldFromIdentityWithWaitResult`: `WalletWriteResult`. */
    override fun shieldFromIdentityWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        call(promise) { shieldFromIdentity(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldFromIdentity(managerId: String?, args: ReadableMap?, wantWaitResult: Boolean): Any? {
        val manager = manager(managerId)
        val shield = Args.of(args, "args")
        val walletId = shield.hex("walletId", ByteLength.WALLET_ID)
        val identityId = shield.hex("identityId", ByteLength.IDENTITY_ID)
        val amount = shield.decimal("amount")
        val shieldedAccount = shield.count("shieldedAccount")
        if (!wantWaitResult) {
            val balance = manager.shieldedShieldFromIdentity(
                walletId = walletId,
                identityId = identityId,
                amount = amount,
                shieldedAccount = shieldedAccount,
            )
            return Marshal.decimal(balance)
        }
        val written = manager.shieldedShieldFromIdentityWithWaitResult(
            walletId = walletId,
            identityId = identityId,
            amount = amount,
            shieldedAccount = shieldedAccount,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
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

    /** `dashpay.sendContactRequest(sender, recipient, intent, signerHandle, mnemonicResolverHandle, accountLabel, autoAcceptProof, shieldedAddress)`. */
    override fun sendContactRequest(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        call(promise) { sendContactRequest(managerId, walletId, args, wantWaitResult = false) }

    /** [sendContactRequest] with `dashpay.sendContactRequestWithWaitResult`: `WalletWriteResult`. */
    override fun sendContactRequestWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = call(promise) { sendContactRequest(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.sendContactRequest(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val entry = entry(managerId)
        val dashpay = entry.wallet(walletIdBytes(walletId)).dashpay
        val request = Args.of(args, "args")
        val sender = request.hex("senderId", ByteLength.IDENTITY_ID)
        val recipient = request.hex("recipientId", ByteLength.IDENTITY_ID)
        val intent = DashPayMarshal.contactRequestIntent(request.string("intent"), "args.intent")
        val accountLabel = request.optString("accountLabel")
        val autoAcceptProof = request.optBytes("autoAcceptProof")
        val shieldedAddress = DashPayMarshal.shieldedAddressChoice(
            request.optString("shieldedAddress"),
            "args.shieldedAddress",
        )
        if (!wantWaitResult) {
            val sent = dashpay.sendContactRequest(
                senderIdentityId = sender,
                recipientIdentityId = recipient,
                intent = intent,
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
                accountLabel = accountLabel,
                autoAcceptProof = autoAcceptProof,
                shieldedAddress = shieldedAddress,
            )
            return takingPaidResult(sent, ::logFailure) {
                map(DashPayMarshal.contactRequestResult(it.outcome, it.missingShieldedAddress))
            }
        }
        val written = dashpay.sendContactRequestWithWaitResult(
            senderIdentityId = sender,
            recipientIdentityId = recipient,
            intent = intent,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
            accountLabel = accountLabel,
            autoAcceptProof = autoAcceptProof,
            shieldedAddress = shieldedAddress,
        )
        return takingPaidResult(written.value, ::logFailure) {
            map(
                BatchMarshal.walletWriteResult(
                    DashPayMarshal.contactRequestResult(it.outcome, it.missingShieldedAddress),
                    written.evidence,
                ),
            )
        }
    }

    /** `PlatformWalletManager.sendPrivateContactRequest(walletId, sender, recipient, intent, accountLabel, autoAcceptProof, account, shieldedAddress)`. */
    override fun sendPrivateContactRequest(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = call(promise) { sendPrivateContactRequest(managerId, walletId, args, wantWaitResult = false) }

    /** [sendPrivateContactRequest] with `PlatformWalletManager.sendPrivateContactRequestWithWaitResult`: `WalletWriteResult`. */
    override fun sendPrivateContactRequestWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = call(promise) { sendPrivateContactRequest(managerId, walletId, args, wantWaitResult = true) }

    /** `sendPrivateContactRequest`, or its `...WithWaitResult` form. */
    private suspend fun ModuleCalls.sendPrivateContactRequest(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val manager = manager(managerId)
        val request = Args.of(args, "args")
        val wallet = walletIdBytes(walletId)
        val sender = request.hex("senderId", ByteLength.IDENTITY_ID)
        val recipient = request.hex("recipientId", ByteLength.IDENTITY_ID)
        val intent = DashPayMarshal.contactRequestIntent(request.string("intent"), "args.intent")
        val accountLabel = request.optString("accountLabel")
        val autoAcceptProof = request.optBytes("autoAcceptProof")
        val account = request.count("account")
        val shieldedAddress = DashPayMarshal.shieldedAddressChoice(
            request.optString("shieldedAddress"),
            "args.shieldedAddress",
        )
        if (!wantWaitResult) {
            val sent = manager.sendPrivateContactRequest(
                walletId = wallet,
                senderIdentityId = sender,
                recipientIdentityId = recipient,
                intent = intent,
                accountLabel = accountLabel,
                autoAcceptProof = autoAcceptProof,
                account = account,
                shieldedAddress = shieldedAddress,
            )
            return takingPaidResult(sent, ::logFailure) {
                map(DashPayMarshal.contactRequestResult(it.outcome, it.missingShieldedAddress))
            }
        }
        val written = manager.sendPrivateContactRequestWithWaitResult(
            walletId = wallet,
            senderIdentityId = sender,
            recipientIdentityId = recipient,
            intent = intent,
            accountLabel = accountLabel,
            autoAcceptProof = autoAcceptProof,
            account = account,
            shieldedAddress = shieldedAddress,
        )
        return takingPaidResult(written.value, ::logFailure) {
            map(
                BatchMarshal.walletWriteResult(
                    DashPayMarshal.contactRequestResult(it.outcome, it.missingShieldedAddress),
                    written.evidence,
                ),
            )
        }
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
     * `PlatformWalletManager.acceptContactRequestReplyingInKind(walletId, request, account, shieldedAddress)`.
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
        shieldedAddress: String?,
        promise: Promise,
    ) = call(promise) {
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val accountNumber = Marshal.count(account, "account")
        val choice = DashPayMarshal.shieldedAddressChoice(shieldedAddress, "shieldedAddress")
        val request = wallet.dashpay.incomingContactRequest(
            identityIdBytes(ourIdentityId, "ourIdentityId"),
            identityIdBytes(senderIdentityId, "senderIdentityId"),
        ) ?: throw BridgeException(
            "The wallet holds no incoming contact request from senderIdentityId to ourIdentityId; " +
                "sync contact requests first",
        )
        request.use {
            val accepted = entry.manager.acceptContactRequestReplyingInKind(wallet.walletId, it, accountNumber, choice)
            takingPaidResult(accepted, ::logFailure) { result ->
                map(DashPayMarshal.acceptedContactRequest(result.missingShieldedAddress))
            }
        }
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

    /** [ModuleCalls.run]: inside [block], `entry`, `manager`, `wallet`, `map` and the id readers are [calls]'. */
    private fun call(promise: Promise, block: suspend ModuleCalls.() -> Any?) = calls.run(promise, block)

    companion object {
        const val NAME = NativeDashSdkSpec.NAME
    }
}
