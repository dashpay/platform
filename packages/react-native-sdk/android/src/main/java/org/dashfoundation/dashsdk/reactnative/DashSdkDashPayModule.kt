package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.identity.RegistrationKeySet
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddresses
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.acceptContactRequestThroughKeyExchange
import org.dashfoundation.dashsdk.wallet.acceptContactRequestThroughKeyExchangeWithWaitResult
import org.dashfoundation.dashsdk.wallet.latestContactRequests
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequest
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequestFromCode
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequestFromCodeWithWaitResult
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequestWithWaitResult

/**
 * The DashPay area's module, `DashSdkDashPay`: the codegen spec of
 * `src/NativeDashSdkDashPay.ts` over the Kotlin SDK, as
 * [DashSdkWalletModule] describes the pattern.
 *
 * The DashPay calls are on the wallet's `dashpay` ([Dashpay]); documents are
 * signed with the manager's `signerHandle`, and DashPay's contact keys come
 * from the stored mnemonic through its `mnemonicResolverHandle`. The
 * stored-row reads take the current value of the SDK's own Room queries and
 * write nothing.
 */
class DashSdkDashPayModule(reactContext: ReactApplicationContext) : NativeDashSdkDashPaySpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    // ── Profiles ───────────────────────────────────────────────────────

    /** `dashpay.createOrUpdateProfile(..., doCreate = true, signerHandle, ...)`. */
    override fun createProfile(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        submitProfile(managerId, walletId, args, doCreate = true, wantWaitResult = false, promise)

    /** [createProfile] with `dashpay.createOrUpdateProfileWithWaitResult(..., doCreate = true, ...)`: `WalletWriteResult`. */
    override fun createProfileWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        submitProfile(managerId, walletId, args, doCreate = true, wantWaitResult = true, promise)

    /** `dashpay.createOrUpdateProfile(..., doCreate = false, signerHandle, ...)`. */
    override fun updateProfile(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        submitProfile(managerId, walletId, args, doCreate = false, wantWaitResult = false, promise)

    /** [updateProfile] with `dashpay.createOrUpdateProfileWithWaitResult(..., doCreate = false, ...)`: `WalletWriteResult`. */
    override fun updateProfileWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        submitProfile(managerId, walletId, args, doCreate = false, wantWaitResult = true, promise)

    /**
     * The profile write, or its `...WithWaitResult` form. A write that returns no profile is a
     * `bridge` rejection in both, as before.
     */
    private fun submitProfile(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        doCreate: Boolean,
        wantWaitResult: Boolean,
        promise: Promise,
    ) = calls.run(promise) {
        val update = Args.of(args, "args")
        val identityId = update.hex("identityId", ByteLength.IDENTITY_ID)
        val displayName = update.optString("displayName")
        val publicMessage = update.optString("publicMessage")
        val avatarUrl = update.optString("avatarUrl")
        val avatarBytes = update.optBytes("avatarBytes")
        val core = DashPayMarshal.addressUpdate(args, update, "corePaymentAddress")
        val platform = DashPayMarshal.addressUpdate(args, update, "platformPaymentAddress")
        val shielded = DashPayMarshal.addressUpdate(args, update, "shieldedAddress")
        val entry = entry(managerId)
        val dashpay = entry.wallet(walletIdBytes(walletId)).dashpay
        if (!wantWaitResult) {
            val json = dashpay.createOrUpdateProfile(
                identityId = identityId,
                displayName = displayName,
                publicMessage = publicMessage,
                avatarUrl = avatarUrl,
                avatarBytes = avatarBytes,
                doCreate = doCreate,
                signerHandle = entry.manager.signerHandle,
                corePaymentAddress = core,
                platformPaymentAddress = platform,
                shieldedAddress = shielded,
            ) ?: throw BridgeException("createOrUpdateProfile returned no profile")
            return@run map(Results.profile(json))
        }
        val written = dashpay.createOrUpdateProfileWithWaitResult(
            identityId = identityId,
            displayName = displayName,
            publicMessage = publicMessage,
            avatarUrl = avatarUrl,
            avatarBytes = avatarBytes,
            doCreate = doCreate,
            signerHandle = entry.manager.signerHandle,
            corePaymentAddress = core,
            platformPaymentAddress = platform,
            shieldedAddress = shielded,
        )
        val json = written.value ?: throw BridgeException("createOrUpdateProfile returned no profile")
        map(BatchMarshal.walletWriteResult(Results.profile(json), written.evidence))
    }

    /** `dashpay.syncProfiles()`. */
    override fun syncProfiles(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        wallet(managerId, walletId).dashpay.syncProfiles().toDouble()
    }

    /** `dashpay.paymentAddressSupport()`. */
    override fun paymentAddressSupport(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            map(DashPayMarshal.paymentAddressSupport(wallet(managerId, walletId).dashpay.paymentAddressSupport()))
        }

    /** `DashPayPaymentAddresses.bytes(kind, text, network)`. */
    override fun paymentAddressBytes(kind: String?, text: String?, network: String?, promise: Promise) =
        calls.run(promise) {
            val addressKind = DashPayMarshal.addressKind(Marshal.present(kind, "kind"), "kind")
            val addressText = Marshal.present(text, "text")
            val addressNetwork = OpenOptions.network(Marshal.present(network, "network"), "network")
            Marshal.hex(DashPayPaymentAddresses.bytes(addressKind, addressText, addressNetwork))
        }

    /** `dashpay.buildAutoAcceptQr(identityId, username, mnemonicResolverHandle)`. */
    override fun buildAutoAcceptQr(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        username: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val name = Marshal.present(username, "username")
        val entry = entry(managerId)
        entry.wallet(walletIdBytes(walletId)).dashpay.buildAutoAcceptQr(
            identity,
            name,
            entry.manager.mnemonicResolverHandle,
        ) ?: throw BridgeException("buildAutoAcceptQr returned no link")
    }

    /** `dashpay.showContactCode(identityId, username, mnemonicResolverHandle)`. */
    override fun showContactCode(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        username: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val name = Marshal.present(username, "username")
        val entry = entry(managerId)
        val shown = entry.wallet(walletIdBytes(walletId)).dashpay.showContactCode(
            identity,
            name,
            entry.manager.mnemonicResolverHandle,
        )
        map(DashPayMarshal.shownContactCode(shown))
    }

    /** `dashpay.contactRequestsFromCode(ourIdentityId)`. */
    override fun contactRequestsFromCode(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            array(wallet(managerId, walletId).dashpay.contactRequestsFromCode(identity).map(Marshal::hex))
        }

    /** `Dashpay.contactCodeUsername(code)`. */
    override fun contactCodeUsername(code: String?, promise: Promise) = calls.run(promise) {
        Dashpay.contactCodeUsername(Marshal.present(code, "code"))
    }

    /** `Dashpay.contactCodeKind(code)`. */
    override fun contactCodeKind(code: String?, promise: Promise) = calls.run(promise) {
        DashPayMarshal.contactCodeKind(Dashpay.contactCodeKind(Marshal.present(code, "code")))
    }

    /** `dashpay.sendContactRequestFromQr(senderIdentityId, uri, intent, signerHandle, mnemonicResolverHandle, shieldedAddress)`. */
    override fun sendContactRequestFromQr(
        managerId: String?,
        walletId: String?,
        senderIdentityId: String?,
        uri: String?,
        intent: String?,
        shieldedAddress: String?,
        promise: Promise,
    ) = sendFromQr(managerId, walletId, senderIdentityId, uri, intent, shieldedAddress, wantWaitResult = false, promise)

    /** [sendContactRequestFromQr] with `dashpay.sendContactRequestFromQrWithWaitResult`: `WalletWriteResult`. */
    override fun sendContactRequestFromQrWithWaitResult(
        managerId: String?,
        walletId: String?,
        senderIdentityId: String?,
        uri: String?,
        intent: String?,
        shieldedAddress: String?,
        promise: Promise,
    ) = sendFromQr(managerId, walletId, senderIdentityId, uri, intent, shieldedAddress, wantWaitResult = true, promise)

    @Suppress("LongParameterList")
    private fun sendFromQr(
        managerId: String?,
        walletId: String?,
        senderIdentityId: String?,
        uri: String?,
        intent: String?,
        shieldedAddress: String?,
        wantWaitResult: Boolean,
        promise: Promise,
    ) = calls.run(promise) {
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val link = Marshal.present(uri, "uri")
        val asked = DashPayMarshal.contactRequestIntent(Marshal.present(intent, "intent"), "intent")
        val choice = DashPayMarshal.shieldedAddressChoice(shieldedAddress, "shieldedAddress")
        val entry = entry(managerId)
        val dashpay = entry.wallet(walletIdBytes(walletId)).dashpay
        if (!wantWaitResult) {
            val sent = dashpay.sendContactRequestFromQr(
                senderIdentityId = sender,
                uri = link,
                intent = asked,
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
                shieldedAddress = choice,
            )
            return@run takingPaidResult(sent, ::logFailure) {
                map(DashPayMarshal.contactRequestResult(it.outcome, it.missingShieldedAddress))
            }
        }
        val written = dashpay.sendContactRequestFromQrWithWaitResult(
            senderIdentityId = sender,
            uri = link,
            intent = asked,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
            shieldedAddress = choice,
        )
        takingPaidResult(written.value, ::logFailure) {
            map(
                BatchMarshal.walletWriteResult(
                    DashPayMarshal.contactRequestResult(it.outcome, it.missingShieldedAddress),
                    written.evidence,
                ),
            )
        }
    }

    // ── Contacts and requests ──────────────────────────────────────────

    /** `DashDatabase.dashpayDao().observeContactRequests(ownerIdentityId)`, its current value, in the DAO's order. */
    override fun dashPayContactRequests(managerId: String?, ownerIdentityId: String?, promise: Promise) =
        calls.run(promise) {
            val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
            val rows = entry(managerId).database.dashpayDao().observeContactRequests(owner).first()
            array(rows.map(DashPayMarshal::contactRequest))
        }

    /** `dashpay.setContactInfo(identityId, contactId, alias, note, displayHidden, signerHandle, mnemonicResolverHandle)`. */
    override fun setContactInfo(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        saveContactInfo(managerId, walletId, args, wantWaitResult = false, promise)

    /** [setContactInfo] with `dashpay.setContactInfoWithWaitResult`: `WalletWriteResult`. */
    override fun setContactInfoWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        saveContactInfo(managerId, walletId, args, wantWaitResult = true, promise)

    private fun saveContactInfo(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
        promise: Promise,
    ) = calls.run(promise) {
        val info = Args.of(args, "args")
        val identityId = info.hex("identityId", ByteLength.IDENTITY_ID)
        val contactId = info.hex("contactId", ByteLength.IDENTITY_ID)
        val alias = info.optString("alias")
        val note = info.optString("note")
        val hidden = DashPayMarshal.bool(args, "hidden", "args")
        val entry = entry(managerId)
        val dashpay = entry.wallet(walletIdBytes(walletId)).dashpay
        if (!wantWaitResult) {
            val outcome = dashpay.setContactInfo(
                identityId = identityId,
                contactId = contactId,
                alias = alias,
                note = note,
                displayHidden = hidden,
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
            )
            return@run DashPayMarshal.contactInfoOutcome(outcome)
        }
        val written = dashpay.setContactInfoWithWaitResult(
            identityId = identityId,
            contactId = contactId,
            alias = alias,
            note = note,
            displayHidden = hidden,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        map(BatchMarshal.walletWriteResult(DashPayMarshal.contactInfoOutcome(written.value), written.evidence))
    }

    /** `dashpay.ignoreContactSender(ourIdentityId, contactIdentityId)`. */
    override fun ignoreContactSender(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        contactIdentityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val ours = identityIdBytes(ourIdentityId, "ourIdentityId")
        val contact = identityIdBytes(contactIdentityId, "contactIdentityId")
        wallet(managerId, walletId).dashpay.ignoreContactSender(ours, contact)
        null
    }

    /** `dashpay.unignoreContactSender(ourIdentityId, contactIdentityId)`. */
    override fun unignoreContactSender(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        contactIdentityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val ours = identityIdBytes(ourIdentityId, "ourIdentityId")
        val contact = identityIdBytes(contactIdentityId, "contactIdentityId")
        wallet(managerId, walletId).dashpay.unignoreContactSender(ours, contact)
        null
    }

    /** `DashDatabase.dashpayDao().observeIgnoredSenders(ownerIdentityId)`, its current value, in the DAO's order. */
    override fun dashPayIgnoredSenders(managerId: String?, ownerIdentityId: String?, promise: Promise) =
        calls.run(promise) {
            val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
            val rows = entry(managerId).database.dashpayDao().observeIgnoredSenders(owner).first()
            array(rows.map(DashPayMarshal::ignoredSender))
        }

    /**
     * `PlatformWalletManager.syncKeyExchangeContactRequests(walletId)`. The
     * exchanges' wrapping key is kept in the manager's own `WalletStorage`,
     * where `removeWallet` deletes it.
     */
    override fun syncKeyExchangeContactRequests(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            map(DashPayMarshal.keyExchangeSync(entry.manager.syncKeyExchangeContactRequests(wallet.walletId)))
        }

    /** `dashpay.contactRequestRoute(identityId, contactId)`; no `contactId` judges the identity's own side. */
    override fun contactRequestRoute(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        contactId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val contact = contactId?.let { identityIdBytes(it, "contactId") }
        DashPayMarshal.contactRequestRoute(
            wallet(managerId, walletId).dashpay.contactRequestRoute(identity, contact),
        )
    }

    /**
     * `PlatformWalletManager.sendKeyExchangeContactRequest(walletId, senderIdentityId,
     * recipientIdentityId, intent, accountLabel, account)`. The manager holds the
     * mnemonic resolver and the store of the exchanges' wrapping key.
     */
    override fun sendKeyExchangeContactRequest(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.runPaying(promise) { onPaying ->
        sendKeyExchangeRequest(managerId, walletId, args, onPaying, wantWaitResult = false)
    }

    /**
     * [sendKeyExchangeContactRequest] with
     * `PlatformWalletManager.sendKeyExchangeContactRequestWithWaitResult`: `WalletWriteResult`.
     */
    override fun sendKeyExchangeContactRequestWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.runPaying(promise) { onPaying ->
        sendKeyExchangeRequest(managerId, walletId, args, onPaying, wantWaitResult = true)
    }

    /** `sendKeyExchangeContactRequest`, or its `...WithWaitResult` form. */
    private suspend fun ModuleCalls.sendKeyExchangeRequest(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        onPaying: () -> Unit,
        wantWaitResult: Boolean,
    ): Any? {
        val request = Args.of(args, "args")
        val account = request.count("account")
        val sender = request.hex("senderId", ByteLength.IDENTITY_ID)
        val recipient = request.hex("recipientId", ByteLength.IDENTITY_ID)
        val intent = DashPayMarshal.keyExchangeRequestIntent(request.string("intent"), "args.intent")
        val label = request.optString("accountLabel")
        val wallet = walletIdBytes(walletId)
        if (!wantWaitResult) {
            val sent = entry(managerId).manager.sendKeyExchangeContactRequest(
                walletId = wallet,
                senderIdentityId = sender,
                recipientIdentityId = recipient,
                intent = intent,
                accountLabel = label,
                account = account,
                onPaying = onPaying,
            )
            return takingPaidResult(sent, ::logFailure) {
                DashPayMarshal.keyExchangeRequestOutcome(it.outcome)
            }
        }
        val written = entry(managerId).manager.sendKeyExchangeContactRequestWithWaitResult(
            walletId = wallet,
            senderIdentityId = sender,
            recipientIdentityId = recipient,
            intent = intent,
            accountLabel = label,
            account = account,
            onPaying = onPaying,
        )
        return takingPaidResult(written.value, ::logFailure) {
            map(
                BatchMarshal.walletWriteResult(
                    DashPayMarshal.keyExchangeRequestOutcome(it.outcome),
                    written.evidence,
                ),
            )
        }
    }

    /**
     * `PlatformWalletManager.sendKeyExchangeContactRequestFromCode(walletId, senderIdentityId,
     * recipientIdentityId, code, account)`, then `hasContactCodeProof()` of the request it
     * returned. That one cannot be asked changes nothing about the send.
     */
    override fun sendKeyExchangeContactRequestFromCode(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.runPaying(promise) { onPaying ->
        sendKeyExchangeRequestFromCode(managerId, walletId, args, onPaying, wantWaitResult = false)
    }

    /**
     * [sendKeyExchangeContactRequestFromCode] with
     * `PlatformWalletManager.sendKeyExchangeContactRequestFromCodeWithWaitResult`: `WalletWriteResult`.
     */
    override fun sendKeyExchangeContactRequestFromCodeWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.runPaying(promise) { onPaying ->
        sendKeyExchangeRequestFromCode(managerId, walletId, args, onPaying, wantWaitResult = true)
    }

    /** `sendKeyExchangeContactRequestFromCode`, or its `...WithWaitResult` form. */
    private suspend fun ModuleCalls.sendKeyExchangeRequestFromCode(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        onPaying: () -> Unit,
        wantWaitResult: Boolean,
    ): Any? {
        val request = Args.of(args, "args")
        val account = request.count("account")
        val sender = request.hex("senderId", ByteLength.IDENTITY_ID)
        val recipient = request.hex("recipientId", ByteLength.IDENTITY_ID)
        val code = request.string("code")
        val wallet = walletIdBytes(walletId)
        if (!wantWaitResult) {
            val sent = entry(managerId).manager.sendKeyExchangeContactRequestFromCode(
                walletId = wallet,
                senderIdentityId = sender,
                recipientIdentityId = recipient,
                code = code,
                account = account,
                onPaying = onPaying,
            )
            return takingPaidResult(sent, ::logFailure) {
                val hasProof = orNullReporting("Could not read the proof of a contact request", ::logFailure) {
                    it.request.hasContactCodeProof()
                }
                map(DashPayMarshal.keyExchangeRequestFromCode(it.outcome, hasProof))
            }
        }
        val written = entry(managerId).manager.sendKeyExchangeContactRequestFromCodeWithWaitResult(
            walletId = wallet,
            senderIdentityId = sender,
            recipientIdentityId = recipient,
            code = code,
            account = account,
            onPaying = onPaying,
        )
        return takingPaidResult(written.value, ::logFailure) {
            val hasProof = orNullReporting("Could not read the proof of a contact request", ::logFailure) {
                it.request.hasContactCodeProof()
            }
            map(BatchMarshal.walletWriteResult(DashPayMarshal.keyExchangeRequestFromCode(it.outcome, hasProof), written.evidence))
        }
    }

    /**
     * `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
     * `PlatformWalletManager.acceptContactRequestThroughKeyExchange(walletId, request, account)`.
     * No such request in local state is a `bridge` rejection, as for
     * `acceptContactRequest`.
     */
    override fun acceptContactRequestThroughKeyExchange(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        account: Double?,
        promise: Promise,
    ) = calls.runPaying(promise) { onPaying ->
        acceptThroughKeyExchange(
            managerId, walletId, ourIdentityId, senderIdentityId, account, onPaying, wantWaitResult = false,
        )
    }

    /**
     * [acceptContactRequestThroughKeyExchange] with
     * `PlatformWalletManager.acceptContactRequestThroughKeyExchangeWithWaitResult`: the evidence
     * alone (`WalletWriteEvidenceResult`), as the plain form resolves with nothing.
     */
    override fun acceptContactRequestThroughKeyExchangeWithWaitResult(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        account: Double?,
        promise: Promise,
    ) = calls.runPaying(promise) { onPaying ->
        acceptThroughKeyExchange(
            managerId, walletId, ourIdentityId, senderIdentityId, account, onPaying, wantWaitResult = true,
        )
    }

    /** `acceptContactRequestThroughKeyExchange`, or its `...WithWaitResult` form. */
    @Suppress("LongParameterList")
    private suspend fun ModuleCalls.acceptThroughKeyExchange(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        account: Double?,
        onPaying: () -> Unit,
        wantWaitResult: Boolean,
    ): Any? {
        val ours = identityIdBytes(ourIdentityId, "ourIdentityId")
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val accountNumber = Marshal.count(account, "account")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val request = wallet.dashpay.incomingContactRequest(ours, sender) ?: throw BridgeException(
            "The wallet holds no incoming contact request from senderIdentityId to ourIdentityId; " +
                "sync contact requests first",
        )
        return payingWith(request, ::logFailure) {
            if (!wantWaitResult) {
                val contact = entry.manager.acceptContactRequestThroughKeyExchange(
                    wallet.walletId,
                    it,
                    accountNumber,
                    onPaying = onPaying,
                )
                return@payingWith takingPaidResult(contact, ::logFailure) { null }
            }
            val written = entry.manager.acceptContactRequestThroughKeyExchangeWithWaitResult(
                wallet.walletId,
                it,
                accountNumber,
                onPaying = onPaying,
            )
            takingPaidResult(written.value, ::logFailure) { map(BatchMarshal.walletWriteEvidence(written.evidence)) }
        }
    }

    /** `dashpay.keyExchangeRequestsPending(senderId, [recipientId])` is not empty. */
    override fun keyExchangeRequestPending(
        managerId: String?,
        walletId: String?,
        senderIdentityId: String?,
        recipientIdentityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val recipient = identityIdBytes(recipientIdentityId, "recipientIdentityId")
        wallet(managerId, walletId).dashpay.keyExchangeRequestsPending(sender, listOf(recipient)).isNotEmpty()
    }

    /** `PlatformWalletManager.latestContactRequests(walletId, identityId, contactId)`. */
    override fun latestContactRequests(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        contactId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val contact = identityIdBytes(contactId, "contactId")
        val wallet = walletIdBytes(walletId)
        map(DashPayMarshal.latestContactRequests(entry(managerId).manager.latestContactRequests(wallet, identity, contact)))
    }

    /** `dashpay.syncContactRequestsReporting()`. */
    override fun syncContactRequestsReporting(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            map(DashPayMarshal.contactRequestSync(wallet(managerId, walletId).dashpay.syncContactRequestsReporting()))
        }

    /**
     * `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
     * `PlatformWalletManager.acceptPrivateContactRequest(walletId, request, account, shieldedAddress)`.
     * No such request in local state is a `bridge` rejection, as for
     * `acceptContactRequest`.
     */
    override fun acceptPrivateContactRequest(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        account: Double?,
        shieldedAddress: String?,
        promise: Promise,
    ) = calls.run(promise) {
        acceptPrivate(
            managerId, walletId, ourIdentityId, senderIdentityId, account, shieldedAddress, wantWaitResult = false,
        )
    }

    /**
     * [acceptPrivateContactRequest] with
     * `PlatformWalletManager.acceptPrivateContactRequestWithWaitResult`: `WalletWriteResult`.
     */
    override fun acceptPrivateContactRequestWithWaitResult(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        account: Double?,
        shieldedAddress: String?,
        promise: Promise,
    ) = calls.run(promise) {
        acceptPrivate(
            managerId, walletId, ourIdentityId, senderIdentityId, account, shieldedAddress, wantWaitResult = true,
        )
    }

    /** `acceptPrivateContactRequest`, or its `...WithWaitResult` form. */
    @Suppress("LongParameterList")
    private suspend fun ModuleCalls.acceptPrivate(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        account: Double?,
        shieldedAddress: String?,
        wantWaitResult: Boolean,
    ): Any? {
        val ours = identityIdBytes(ourIdentityId, "ourIdentityId")
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val accountNumber = Marshal.count(account, "account")
        val choice = DashPayMarshal.shieldedAddressChoice(shieldedAddress, "shieldedAddress")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val request = wallet.dashpay.incomingContactRequest(ours, sender) ?: throw BridgeException(
            "The wallet holds no incoming contact request from senderIdentityId to ourIdentityId; " +
                "sync contact requests first",
        )
        return request.use {
            if (!wantWaitResult) {
                val accepted = entry.manager.acceptPrivateContactRequest(wallet.walletId, it, accountNumber, choice)
                return@use takingPaidResult(accepted, ::logFailure) { result ->
                    map(DashPayMarshal.acceptedContactRequest(result.missingShieldedAddress))
                }
            }
            val written = entry.manager.acceptPrivateContactRequestWithWaitResult(
                wallet.walletId,
                it,
                accountNumber,
                choice,
            )
            takingPaidResult(written.value, ::logFailure) { result ->
                map(
                    BatchMarshal.walletWriteResult(
                        DashPayMarshal.acceptedContactRequest(result.missingShieldedAddress),
                        written.evidence,
                    ),
                )
            }
        }
    }

    /**
     * `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
     * `dashpay.acceptContactRequest(request, signerHandle, coreSignerHandle, shieldedAddress)`, which
     * replies publicly or not at all. No such request in local state is a `bridge`
     * rejection, as for `acceptContactRequest`.
     */
    override fun acceptPublicContactRequest(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        shieldedAddress: String?,
        promise: Promise,
    ) = acceptPublic(managerId, walletId, ourIdentityId, senderIdentityId, shieldedAddress, wantWaitResult = false, promise)

    /** [acceptPublicContactRequest] with `dashpay.acceptContactRequestWithWaitResult`: `WalletWriteResult`. */
    override fun acceptPublicContactRequestWithWaitResult(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        shieldedAddress: String?,
        promise: Promise,
    ) = acceptPublic(managerId, walletId, ourIdentityId, senderIdentityId, shieldedAddress, wantWaitResult = true, promise)

    @Suppress("LongParameterList")
    private fun acceptPublic(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        shieldedAddress: String?,
        wantWaitResult: Boolean,
        promise: Promise,
    ) = calls.run(promise) {
        val ours = identityIdBytes(ourIdentityId, "ourIdentityId")
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val choice = DashPayMarshal.shieldedAddressChoice(shieldedAddress, "shieldedAddress")
        val entry = entry(managerId)
        val dashpay = entry.wallet(walletIdBytes(walletId)).dashpay
        val request = dashpay.incomingContactRequest(ours, sender) ?: throw BridgeException(
            "The wallet holds no incoming contact request from senderIdentityId to ourIdentityId; " +
                "sync contact requests first",
        )
        request.use {
            if (!wantWaitResult) {
                val accepted = dashpay.acceptContactRequest(
                    it,
                    signerHandle = entry.manager.signerHandle,
                    coreSignerHandle = entry.manager.mnemonicResolverHandle,
                    shieldedAddress = choice,
                )
                return@run takingPaidResult(accepted, ::logFailure) { result ->
                    map(DashPayMarshal.acceptedContactRequest(result.missingShieldedAddress))
                }
            }
            val written = dashpay.acceptContactRequestWithWaitResult(
                it,
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
                shieldedAddress = choice,
            )
            takingPaidResult(written.value, ::logFailure) { result ->
                map(
                    BatchMarshal.walletWriteResult(
                        DashPayMarshal.acceptedContactRequest(result.missingShieldedAddress),
                        written.evidence,
                    ),
                )
            }
        }
    }

    /** `dashpay.privateContactReadiness(ourIdentityId)`. */
    override fun privateContactReadiness(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            map(DashPayMarshal.readiness(wallet(managerId, walletId).dashpay.privateContactReadiness(identity)))
        }

    /** `dashpay.privatePaymentsRestoreFailure(ourIdentityId)`. */
    override fun privatePaymentsRestoreFailure(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        wallet(managerId, walletId).dashpay.privatePaymentsRestoreFailure(identity)
    }

    /** `dashpay.privateRepliesPending(senderId, [recipientId])` is not empty. */
    override fun privatePairHeld(
        managerId: String?,
        walletId: String?,
        senderIdentityId: String?,
        recipientIdentityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val recipient = identityIdBytes(recipientIdentityId, "recipientIdentityId")
        wallet(managerId, walletId).dashpay.privateRepliesPending(sender, listOf(recipient)).isNotEmpty()
    }

    /** `dashpay.publicContactRequestsUnconfirmed(senderId, [recipientId])` is not empty. */
    override fun publicContactRequestUnconfirmed(
        managerId: String?,
        walletId: String?,
        senderIdentityId: String?,
        recipientIdentityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val recipient = identityIdBytes(recipientIdentityId, "recipientIdentityId")
        wallet(managerId, walletId).dashpay.publicContactRequestsUnconfirmed(sender, listOf(recipient)).isNotEmpty()
    }

    // ── Payments ───────────────────────────────────────────────────────

    /** `dashpay.sendPayment(fromIdentityId, toContactIdentityId, amountDuffs, mnemonicResolverHandle, memo)`; `null` when it returns none. */
    override fun sendDashPayPayment(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val payment = Args.of(args, "args")
            val from = payment.hex("fromIdentityId", ByteLength.IDENTITY_ID)
            val to = payment.hex("toContactIdentityId", ByteLength.IDENTITY_ID)
            val amount = payment.decimal("amountDuffs")
            val memo = payment.optString("memo")
            val entry = entry(managerId)
            entry.wallet(walletIdBytes(walletId)).dashpay.sendPayment(
                fromIdentityId = from,
                toContactIdentityId = to,
                amountDuffs = amount,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
                memo = memo,
            )?.let { map(DashPayMarshal.paymentSent(it)) }
        }

    /** `coreWallet().pooledSpendableBalance()` with the SDK's default account type and index. */
    override fun contactPaymentSpendableBalance(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            wallet(managerId, walletId).coreWallet().use { core -> Marshal.decimal(core.pooledSpendableBalance()) }
        }

    /** `PlatformWalletManager.refreshDashPayPayments(walletId, identityId)`, its JSON as rows; `null` when it returns none. */
    override fun refreshDashPayPayments(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val wallet = walletIdBytes(walletId)
            val identity = identityIdBytes(identityId, "identityId")
            manager(managerId).refreshDashPayPayments(wallet, identity)?.let { array(DashPayMarshal.payments(it)) }
        }

    /** `DashDatabase.dashpayDao().observePayments(ownerIdentityId)`, its current value, in the DAO's order. */
    override fun dashPayPayments(managerId: String?, ownerIdentityId: String?, promise: Promise) =
        calls.run(promise) {
            val owner = identityIdBytes(ownerIdentityId, "ownerIdentityId")
            val rows = entry(managerId).database.dashpayDao().observePayments(owner).first()
            array(rows.map(DashPayMarshal::storedPayment))
        }

    // ── Invitations ────────────────────────────────────────────────────

    /** `Dashpay.minInvitationDuffs` and `Dashpay.maxInvitationDuffs`. */
    override fun invitationDuffsLimits(promise: Promise) = calls.run(promise) {
        map(
            mapOf(
                "minDuffs" to Marshal.decimal(Dashpay.minInvitationDuffs),
                "maxDuffs" to Marshal.decimal(Dashpay.maxInvitationDuffs),
            ),
        )
    }

    /** `dashpay.invitationMinimumDuffs()`. */
    override fun invitationMinimumDuffs(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            Marshal.decimal(wallet(managerId, walletId).dashpay.invitationMinimumDuffs())
        }

    /** `dashpay.createInvitation(amountDuffs, fundingAccountIndex, inviterIdentityId, inviterUsername, mnemonicResolverHandle, nowUnix)`. */
    override fun createInvitation(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val invitation = Args.of(args, "args")
            val amount = invitation.decimal("amountDuffs")
            val account = invitation.count("fundingAccount")
            val inviter = invitation.optHex("inviterIdentityId", ByteLength.IDENTITY_ID)
            val username = invitation.optString("inviterUsername")
            val now = invitation.decimal("nowUnix")
            val entry = entry(managerId)
            entry.wallet(walletIdBytes(walletId)).dashpay.createInvitation(
                amountDuffs = amount,
                fundingAccountIndex = account,
                inviterIdentityId = inviter,
                inviterUsername = username,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
                nowUnix = now,
            )
        }

    /** `dashpay.parseInvitation(uri)`. */
    override fun parseInvitation(managerId: String?, walletId: String?, uri: String?, promise: Promise) =
        calls.run(promise) {
            val link = Marshal.present(uri, "uri")
            map(DashPayMarshal.invitationPreview(wallet(managerId, walletId).dashpay.parseInvitation(link)))
        }

    /** The rows of `DashDatabase.invitationDao().observeAll()` whose `walletId` it is, its current value, in the DAO's order. */
    override fun invitations(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val rows = entry(managerId).database.invitationDao().observeAll().first()
        array(rows.filter { it.walletId.contentEquals(wallet) }.map(DashPayMarshal::invitation))
    }

    /**
     * `identityRegistration.claimInvitation(walletHandle, uri, identityIndex,
     * RegistrationKeySet(identityIndex, keys), signerHandle, nowUnix)` with the
     * caller's key rows as given; their private keys are the caller's to have
     * stored, as that call requires.
     */
    override fun claimInvitation(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        claim(managerId, walletId, args, wantWaitResult = false, promise)

    /** [claimInvitation] with `identityRegistration.claimInvitationWithWaitResult`: `WalletWriteResult`. */
    override fun claimInvitationWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        claim(managerId, walletId, args, wantWaitResult = true, promise)

    private fun claim(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
        promise: Promise,
    ) = calls.run(promise) {
        val claim = Args.of(args, "args")
        val uri = claim.string("uri")
        val identityIndex = claim.count("identityIndex")
        val keys = DashPayMarshal.claimKeys(args)
        val now = claim.decimal("nowUnix")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val registration = entry.manager.identityRegistration
        if (!wantWaitResult) {
            return@run Marshal.hex(
                registration.claimInvitation(
                    walletHandle = wallet.handle,
                    uri = uri,
                    identityIndex = identityIndex,
                    keys = RegistrationKeySet(identityIndex, keys),
                    signerHandle = entry.manager.signerHandle,
                    nowUnix = now,
                ),
            )
        }
        val written = registration.claimInvitationWithWaitResult(
            walletHandle = wallet.handle,
            uri = uri,
            identityIndex = identityIndex,
            keys = RegistrationKeySet(identityIndex, keys),
            signerHandle = entry.manager.signerHandle,
            nowUnix = now,
        )
        map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
    }

    /** `identityCredits.reclaimInvitationAsTopUp(walletHandle, identityId, outPointTxid, outPointVout, mnemonicResolverHandle)`. */
    override fun reclaimInvitationAsTopUp(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { reclaimInvitationAsTopUp(managerId, walletId, args, wantWaitResult = false) }

    /** [reclaimInvitationAsTopUp] with `identityCredits.reclaimInvitationAsTopUpWithWaitResult`: `WalletWriteResult`. */
    override fun reclaimInvitationAsTopUpWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { reclaimInvitationAsTopUp(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.reclaimInvitationAsTopUp(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val reclaim = Args.of(args, "args")
        val identityId = reclaim.hex("identityId", ByteLength.IDENTITY_ID)
        val txid = reclaim.txid("outPointTxid")
        val vout = reclaim.count("outPointVout")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            return Marshal.decimal(
                credits.reclaimInvitationAsTopUp(
                    walletHandle = wallet.handle,
                    identityId = identityId,
                    outPointTxid = txid,
                    outPointVout = vout,
                    coreSignerHandle = entry.manager.mnemonicResolverHandle,
                ),
            )
        }
        val written = credits.reclaimInvitationAsTopUpWithWaitResult(
            walletHandle = wallet.handle,
            identityId = identityId,
            outPointTxid = txid,
            outPointVout = vout,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
    }

    /**
     * `identityRegistration.reclaimInvitationAsNewIdentity(walletHandle, outPointTxid, outPointVout,
     * identityIndex, RegistrationKeySet(identityIndex, keys), signerHandle, mnemonicResolverHandle)`
     * with the caller's key rows as given, as [claimInvitation].
     */
    override fun reclaimInvitationAsNewIdentity(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { reclaimInvitationAsNewIdentity(managerId, walletId, args, wantWaitResult = false) }

    /** [reclaimInvitationAsNewIdentity] with `identityRegistration.reclaimInvitationAsNewIdentityWithWaitResult`: `WalletWriteResult`. */
    override fun reclaimInvitationAsNewIdentityWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { reclaimInvitationAsNewIdentity(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.reclaimInvitationAsNewIdentity(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val reclaim = Args.of(args, "args")
        val txid = reclaim.txid("outPointTxid")
        val vout = reclaim.count("outPointVout")
        val identityIndex = reclaim.count("identityIndex")
        val keys = DashPayMarshal.claimKeys(args)
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val registration = entry.manager.identityRegistration
        if (!wantWaitResult) {
            return Marshal.hex(
                registration.reclaimInvitationAsNewIdentity(
                    walletHandle = wallet.handle,
                    outPointTxid = txid,
                    outPointVout = vout,
                    identityIndex = identityIndex,
                    keys = RegistrationKeySet(identityIndex, keys),
                    signerHandle = entry.manager.signerHandle,
                    coreSignerHandle = entry.manager.mnemonicResolverHandle,
                ),
            )
        }
        val written = registration.reclaimInvitationAsNewIdentityWithWaitResult(
            walletHandle = wallet.handle,
            outPointTxid = txid,
            outPointVout = vout,
            identityIndex = identityIndex,
            keys = RegistrationKeySet(identityIndex, keys),
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
    }

    companion object {
        const val NAME = NativeDashSdkDashPaySpec.NAME
    }
}
