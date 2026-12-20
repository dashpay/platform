package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.identity.RegistrationKeySet
import org.dashfoundation.dashsdk.identity.RegistrationKeys
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddresses
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet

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
        submitProfile(managerId, walletId, args, doCreate = true, promise)

    /** `dashpay.createOrUpdateProfile(..., doCreate = false, signerHandle, ...)`. */
    override fun updateProfile(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        submitProfile(managerId, walletId, args, doCreate = false, promise)

    private fun submitProfile(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        doCreate: Boolean,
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
        val json = entry.wallet(walletIdBytes(walletId)).dashpay.createOrUpdateProfile(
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
        map(Results.profile(json))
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

    /** `dashpay.sendContactRequestFromQr(senderIdentityId, uri, signerHandle, mnemonicResolverHandle)`. */
    override fun sendContactRequestFromQr(
        managerId: String?,
        walletId: String?,
        senderIdentityId: String?,
        uri: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val link = Marshal.present(uri, "uri")
        val entry = entry(managerId)
        entry.wallet(walletIdBytes(walletId)).dashpay.sendContactRequestFromQr(
            senderIdentityId = sender,
            uri = link,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        ).close()
        null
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
        calls.run(promise) {
            val info = Args.of(args, "args")
            val identityId = info.hex("identityId", ByteLength.IDENTITY_ID)
            val contactId = info.hex("contactId", ByteLength.IDENTITY_ID)
            val alias = info.optString("alias")
            val note = info.optString("note")
            val hidden = DashPayMarshal.bool(args, "hidden", "args")
            val entry = entry(managerId)
            val outcome = entry.wallet(walletIdBytes(walletId)).dashpay.setContactInfo(
                identityId = identityId,
                contactId = contactId,
                alias = alias,
                note = note,
                displayHidden = hidden,
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
            )
            DashPayMarshal.contactInfoOutcome(outcome)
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
     * `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
     * `PlatformWalletManager.acceptPrivateContactRequest(walletId, request, account)`.
     * No such request in local state is a `bridge` rejection, as for
     * `acceptContactRequest`.
     */
    override fun acceptPrivateContactRequest(
        managerId: String?,
        walletId: String?,
        ourIdentityId: String?,
        senderIdentityId: String?,
        account: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val ours = identityIdBytes(ourIdentityId, "ourIdentityId")
        val sender = identityIdBytes(senderIdentityId, "senderIdentityId")
        val accountNumber = Marshal.count(account, "account")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val request = wallet.dashpay.incomingContactRequest(ours, sender) ?: throw BridgeException(
            "The wallet holds no incoming contact request from senderIdentityId to ourIdentityId; " +
                "sync contact requests first",
        )
        request.use {
            entry.manager.acceptPrivateContactRequest(wallet.walletId, it, accountNumber).close()
        }
        null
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
     * [registrationKeys] with the host's `includeDashPayKeys`, then
     * `identityRegistration.claimInvitation(walletHandle, uri, identityIndex, keys, signerHandle, nowUnix)`.
     */
    override fun claimInvitation(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val claim = Args.of(args, "args")
            val uri = claim.string("uri")
            val identityIndex = claim.count("identityIndex")
            val includeDashPayKeys = DashPayMarshal.bool(args, "includeDashPayKeys", "args")
            val now = claim.decimal("nowUnix")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            val keys = registrationKeys(entry, wallet, identityIndex, includeDashPayKeys)
            Marshal.hex(
                entry.manager.identityRegistration.claimInvitation(
                    walletHandle = wallet.handle,
                    uri = uri,
                    identityIndex = identityIndex,
                    keys = keys,
                    signerHandle = entry.manager.signerHandle,
                    nowUnix = now,
                ),
            )
        }

    /** `identityCredits.reclaimInvitationAsTopUp(walletHandle, identityId, outPointTxid, outPointVout, mnemonicResolverHandle)`. */
    override fun reclaimInvitationAsTopUp(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val reclaim = Args.of(args, "args")
            val identityId = reclaim.hex("identityId", ByteLength.IDENTITY_ID)
            val txid = reclaim.hex("outPointTxid", DashPayMarshal.TXID_LENGTH)
            val vout = reclaim.count("outPointVout")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            Marshal.decimal(
                entry.manager.identityCredits.reclaimInvitationAsTopUp(
                    walletHandle = wallet.handle,
                    identityId = identityId,
                    outPointTxid = txid,
                    outPointVout = vout,
                    coreSignerHandle = entry.manager.mnemonicResolverHandle,
                ),
            )
        }

    /**
     * [registrationKeys] without the classical DashPay pair (a reclaim sends no
     * contact request, as in both reference apps), then
     * `identityRegistration.reclaimInvitationAsNewIdentity(...)`.
     */
    override fun reclaimInvitationAsNewIdentity(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val reclaim = Args.of(args, "args")
        val txid = reclaim.hex("outPointTxid", DashPayMarshal.TXID_LENGTH)
        val vout = reclaim.count("outPointVout")
        val identityIndex = reclaim.count("identityIndex")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val keys = registrationKeys(entry, wallet, identityIndex, includeDashPayKeys = false)
        Marshal.hex(
            entry.manager.identityRegistration.reclaimInvitationAsNewIdentity(
                walletHandle = wallet.handle,
                outPointTxid = txid,
                outPointVout = vout,
                identityIndex = identityIndex,
                keys = keys,
                signerHandle = entry.manager.signerHandle,
                coreSignerHandle = entry.manager.mnemonicResolverHandle,
            ),
        )
    }

    /**
     * The keys a new identity at [identityIndex] registers, stored before the
     * registration, as the Kotlin SDK leaves to its host: Rust decides the
     * keys (`identityRegistration.newIdentityKeys`), each private key is
     * stored where the manager's signer reads it
     * (`WalletStorage.storePrivateKey(publicKeyHex, privateKey, walletId)`),
     * and closing the set zeroes them whatever happens. The rows are Rust's,
     * unchanged.
     *
     * With [includeDashPayKeys], the classical DashPay pair follows where
     * Rust says the network takes it ([DashPayMarshal.registrationRows]):
     * each pair key is derived by `PlatformWalletManager.deriveIdentityKeyPair`
     * as `RegistrationKeys.DASHPAY_KEY_TYPE` at the key id the Kotlin SDK
     * gives it, stored the same way, and its private key zeroed.
     */
    private suspend fun registrationKeys(
        entry: ManagerEntry,
        wallet: ManagedPlatformWallet,
        identityIndex: Int,
        includeDashPayKeys: Boolean,
    ): RegistrationKeySet = entry.manager.identityRegistration.newIdentityKeys(
        walletHandle = wallet.handle,
        mnemonicResolverHandle = entry.manager.mnemonicResolverHandle,
        identityIndex = identityIndex,
    ).use { keys ->
        for (key in keys.keys) {
            entry.walletStorage.storePrivateKey(key.publicKeyHex, key.privateKey, ownerWalletId = wallet.walletId)
        }
        val rows = DashPayMarshal.registrationRows(
            ownRows = keys.registrationRows(),
            takesClassicalDashPayKeys = keys.takesClassicalDashPayKeys,
            includeDashPayKeys = includeDashPayKeys,
        ) { keyId ->
            val (privateKey, publicKey) = entry.manager.deriveIdentityKeyPair(
                walletId = wallet.walletId,
                keyType = RegistrationKeys.DASHPAY_KEY_TYPE,
                identityIndex = identityIndex,
                keyIndex = keyId,
            )
            try {
                entry.walletStorage.storePrivateKey(Marshal.hex(publicKey), privateKey, ownerWalletId = wallet.walletId)
            } finally {
                privateKey.fill(0)
            }
            publicKey
        }
        RegistrationKeySet(identityIndex, rows)
    }

    companion object {
        const val NAME = NativeDashSdkDashPaySpec.NAME
    }
}
