package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.identity.RegistrationKeySet
import org.dashfoundation.dashsdk.identity.identityWithdrawals
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock

/**
 * The identities area's module, `DashSdkIdentities`: the codegen spec of
 * `src/NativeDashSdkIdentities.ts` over the Kotlin SDK.
 *
 * Each call reads every argument first ([IdentityArgs], [IdentitiesMarshal]),
 * makes its Kotlin SDK call with the wallet's handle and the manager's
 * `signerHandle` and `mnemonicResolverHandle` where the call takes them, and
 * converts the result. It decides nothing. Two Kotlin SDK contracts put a
 * step in the glue that Swift's SDK makes itself: the private keys of new
 * identity keys are stored with `WalletStorage.storePrivateKey` by the caller
 * (Swift's `prePersistIdentityKeysForRegistration` stores them inside the
 * SDK), and a tracked asset lock is passed as the SDK's `TrackedAssetLock`,
 * found by its outpoint in `trackedIdentityRecoveryAssetLocks` (Swift takes
 * the outpoint).
 */
class DashSdkIdentitiesModule(reactContext: ReactApplicationContext) : NativeDashSdkIdentitiesSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    /** The tracked lock of this outpoint among the wallet's recovery locks, or a bridge error. */
    private suspend fun ModuleCalls.trackedLock(managerId: String?, walletId: ByteArray, txid: ByteArray, vout: Int): TrackedAssetLock =
        manager(managerId).trackedIdentityRecoveryAssetLocks(walletId)
            .firstOrNull { it.outpointTxid.contentEquals(txid) && it.outpointVout == vout }
            ?: throw BridgeException("the outpoint names no tracked asset lock an identity recovery may use")

    // ── Registration ───────────────────────────────────────────────────

    /** `identityRegistration.newIdentityTakesClassicalDashPayKeys(walletHandle)`. */
    override fun newIdentityTakesClassicalDashPayKeys(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val wallet = wallet(managerId, walletId)
            manager(managerId).identityRegistration.newIdentityTakesClassicalDashPayKeys(wallet.handle)
        }

    /** `identityRegistration.newIdentityFundingMinimumCredits(walletHandle, includeDashPayKeys)`. */
    override fun newIdentityFundingMinimumCredits(
        managerId: String?,
        walletId: String?,
        includeDashPayKeys: Boolean?,
        promise: Promise,
    ) = calls.run(promise) {
        val include = Marshal.present(includeDashPayKeys, "includeDashPayKeys")
        val wallet = wallet(managerId, walletId)
        Marshal.decimal(manager(managerId).identityRegistration.newIdentityFundingMinimumCredits(wallet.handle, include))
    }

    /**
     * `identityRegistration.newIdentityKeys(walletHandle, mnemonicResolverHandle, identityIndex)`,
     * then `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId)` for each key,
     * as the Kotlin SDK asks its caller to, then `close()`, which zeroes the private keys.
     */
    override fun prepareNewIdentityKeys(managerId: String?, walletId: String?, identityIndex: Double?, promise: Promise) =
        calls.run(promise) {
            val index = Marshal.count(identityIndex, "identityIndex")
            val entry = entry(managerId)
            val walletBytes = walletIdBytes(walletId)
            val wallet = entry.wallet(walletBytes)
            entry.manager.identityRegistration.newIdentityKeys(wallet.handle, entry.manager.mnemonicResolverHandle, index)
                .use { keys ->
                    for (key in keys.keys) {
                        entry.walletStorage.storePrivateKey(key.publicKeyHex, key.privateKey, ownerWalletId = walletBytes)
                    }
                    map(
                        mapOf(
                            "identityIndex" to keys.identityIndex,
                            "keys" to keys.registrationRows().map(IdentitiesMarshal::identityKey),
                            "takesClassicalDashPayKeys" to keys.takesClassicalDashPayKeys,
                            "fundingMinimumCredits" to Marshal.decimal(keys.fundingMinimumCredits),
                        ),
                    )
                }
        }

    /**
     * `PlatformWalletManager.deriveIdentityKeyPair(walletId, keyType, identityIndex, keyIndex)`,
     * then `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId)`; the private
     * key is zeroed. `purpose`, `securityLevel` and `identityId` are read and not used: the Kotlin
     * SDK stores a key by its public key alone.
     */
    override fun deriveAndStoreIdentityKey(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = IdentityArgs.of(args, "args")
            val identityIndex = given.args.count("identityIndex")
            val keyId = given.args.count("keyId")
            val keyType = IdentitiesMarshal.keyType(given.args.count("keyType"), "args.keyType")
            IdentitiesMarshal.purpose(given.args.count("purpose"), "args.purpose")
            IdentitiesMarshal.securityLevel(given.args.count("securityLevel"), "args.securityLevel")
            given.args.optHex("identityId", ByteLength.IDENTITY_ID)
            val entry = entry(managerId)
            val walletBytes = walletIdBytes(walletId)
            val (privateKey, publicKey) = entry.manager.deriveIdentityKeyPair(
                walletId = walletBytes,
                keyType = keyType,
                identityIndex = identityIndex,
                keyIndex = keyId,
            )
            try {
                entry.walletStorage.storePrivateKey(Marshal.hex(publicKey), privateKey, ownerWalletId = walletBytes)
            } finally {
                privateKey.fill(0)
            }
            // The Kotlin SDK returns no derivation path.
            map(mapOf("publicKey" to Marshal.hex(publicKey), "derivationPath" to null))
        }

    /** `identityRegistration.registerWithWalletFunding(walletHandle, amountDuffs, accountIndex, identityIndex, keys, signerHandle, mnemonicResolverHandle)`. */
    override fun registerIdentityWithFunding(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = IdentityArgs.of(args, "args")
            val amountDuffs = given.args.decimal("amountDuffs")
            val accountIndex = given.args.count("accountIndex")
            val identityIndex = given.args.count("identityIndex")
            val keys = given.identityKeys("keys")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            Marshal.hex(
                entry.manager.identityRegistration.registerWithWalletFunding(
                    walletHandle = wallet.handle,
                    amountDuffs = amountDuffs,
                    accountIndex = accountIndex,
                    identityIndex = identityIndex,
                    keys = keys,
                    signerHandle = entry.manager.signerHandle,
                    coreSignerHandle = entry.manager.mnemonicResolverHandle,
                ),
            )
        }

    /** `identityRegistration.registerFromAddressesAuto(walletHandle, identityIndex, keys, signerHandle, accountIndex, amountCredits)`. */
    override fun registerIdentityFromAddresses(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = IdentityArgs.of(args, "args")
            val accountIndex = given.args.count("accountIndex")
            val amountCredits = given.args.decimal("amountCredits")
            val identityIndex = given.args.count("identityIndex")
            val keys = given.identityKeys("keys")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            Marshal.hex(
                entry.manager.identityRegistration.registerFromAddressesAuto(
                    walletHandle = wallet.handle,
                    identityIndex = identityIndex,
                    keys = keys,
                    signerHandle = entry.manager.signerHandle,
                    accountIndex = accountIndex,
                    amountCredits = amountCredits,
                ),
            )
        }

    /** `PlatformWalletManager.trackedIdentityRecoveryAssetLocks(walletId)`. */
    override fun trackedAssetLocks(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val walletBytes = walletIdBytes(walletId)
        array(manager(managerId).trackedIdentityRecoveryAssetLocks(walletBytes).map(IdentitiesMarshal::trackedAssetLock))
    }

    /**
     * The lock of the outpoint in `trackedIdentityRecoveryAssetLocks(walletId)`, then
     * `identityRegistration.resumeWithExistingAssetLock(walletHandle, lock, identityIndex,
     * RegistrationKeySet(identityIndex, keys), signerHandle, mnemonicResolverHandle)`.
     */
    override fun resumeIdentityWithAssetLock(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = IdentityArgs.of(args, "args")
            val txid = given.args.hex("outPointTxid", TXID_LENGTH)
            val vout = given.args.count("outPointVout")
            val identityIndex = given.args.count("identityIndex")
            val keys = given.identityKeys("keys")
            val entry = entry(managerId)
            val walletBytes = walletIdBytes(walletId)
            val wallet = entry.wallet(walletBytes)
            val lock = trackedLock(managerId, walletBytes, txid, vout)
            Marshal.hex(
                entry.manager.identityRegistration.resumeWithExistingAssetLock(
                    walletHandle = wallet.handle,
                    lock = lock,
                    identityIndex = identityIndex,
                    keys = RegistrationKeySet(identityIndex, keys),
                    signerHandle = entry.manager.signerHandle,
                    coreSignerHandle = entry.manager.mnemonicResolverHandle,
                ),
            )
        }

    // ── Identities on the device ───────────────────────────────────────

    /** The wallet's rows of `DashDatabase.identityDao().observeByWallet(walletId)`, their current value. */
    override fun storedIdentities(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val rows = entry(managerId).database.identityDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map { map(IdentitiesMarshal.storedIdentity(it)) })
    }

    /**
     * `DashDatabase.publicKeyDao().getByIdentityId(base58)`, and under the hex id when that finds
     * none, as KotlinExampleApp's key screens read them.
     */
    override fun storedIdentityKeys(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val idBytes = identityIdBytes(identityId, "identityId")
        val dao = entry(managerId).database.publicKeyDao()
        val rows = dao.getByIdentityId(IdentitiesMarshal.base58(idBytes))
            .ifEmpty { dao.getByIdentityId(Marshal.hex(idBytes)) }
        array(rows.sortedBy { it.keyId.toUInt() }.map { map(IdentitiesMarshal.storedIdentityKey(it)) })
    }

    /** `identityUpdates.refreshIdentity(walletHandle, identityId)`. */
    override fun refreshIdentity(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val id = identityIdBytes(identityId, "identityId")
            val wallet = wallet(managerId, walletId)
            manager(managerId).identityUpdates.refreshIdentity(wallet.handle, id)
            null
        }

    /** `Sdk.identities.fetch(identityId)`, its JSON parsed; `null` when there is none. */
    override fun fetchIdentity(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val id = Marshal.present(identityId, "identityId")
        entry(managerId).sdk.identities.fetch(id)?.let { json(it) }
    }

    /**
     * `identityRegistration.previewRegistrationKeys(walletHandle, mnemonicResolverHandle,
     * startIndex[, count])`. The Kotlin call has no default start: an omitted one is 0, the Swift
     * SDK's default. The private keys are zeroed once converted.
     */
    override fun previewIdentityRegistrationKeys(
        managerId: String?,
        walletId: String?,
        options: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = Args.of(options, "options")
        val startIndex = given.optCount("startIndex") ?: 0
        val count = given.optCount("count")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val registration = entry.manager.identityRegistration
        val resolver = entry.manager.mnemonicResolverHandle
        val previews = if (count != null) {
            registration.previewRegistrationKeys(wallet.handle, resolver, startIndex, count)
        } else {
            registration.previewRegistrationKeys(wallet.handle, resolver, startIndex)
        }
        try {
            array(previews.map { map(IdentitiesMarshal.registrationKeyPreview(it)) })
        } finally {
            previews.forEach { it.privateKey.fill(0) }
        }
    }

    /** `PlatformWalletManager.removeIdentityFromDevice(identityId)`. */
    override fun removeIdentityFromDevice(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val result = manager(managerId).removeIdentityFromDevice(id)
        map(mapOf("wasManaged" to result.wasManaged, "keysLeft" to result.keysLeft))
    }

    // ── Credits ────────────────────────────────────────────────────────

    /** `identityCredits.topUpIdentityFromAddresses(walletHandle, identityId, inputs, signerHandle)`. */
    override fun topUpIdentityFromAddresses(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        inputs: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val fundingInputs = IdentitiesMarshal.fundingInputs(inputs, "inputs")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        Marshal.decimal(
            entry.manager.identityCredits.topUpIdentityFromAddresses(
                wallet.handle,
                id,
                fundingInputs,
                entry.manager.signerHandle,
            ),
        )
    }

    /** `identityCredits.topUpFromCore(walletHandle, identityId, amountDuffs, accountIndex, mnemonicResolverHandle)`. */
    override fun topUpIdentityFromCore(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val given = Args.of(args, "args")
        val amountDuffs = given.decimal("amountDuffs")
        val accountIndex = given.count("accountIndex")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        Marshal.decimal(
            entry.manager.identityCredits.topUpFromCore(
                wallet.handle,
                id,
                amountDuffs,
                accountIndex,
                entry.manager.mnemonicResolverHandle,
            ),
        )
    }

    /** The tracked lock, then `identityCredits.resumeTopUpWithExistingAssetLock(walletHandle, identityId, lock, mnemonicResolverHandle)`. */
    override fun resumeTopUpWithAssetLock(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        outPoint: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val point = Args.of(outPoint, "outPoint")
        val txid = point.hex("txid", TXID_LENGTH)
        val vout = point.count("vout")
        val entry = entry(managerId)
        val walletBytes = walletIdBytes(walletId)
        val wallet = entry.wallet(walletBytes)
        val lock = trackedLock(managerId, walletBytes, txid, vout)
        Marshal.decimal(
            entry.manager.identityCredits.resumeTopUpWithExistingAssetLock(
                wallet.handle,
                id,
                lock,
                entry.manager.mnemonicResolverHandle,
            ),
        )
    }

    /** The tracked lock, then `identityCredits.resumeTopUpToRecordedRecipient(walletHandle, lock, mnemonicResolverHandle)`. */
    override fun resumeTopUpToRecordedRecipient(
        managerId: String?,
        walletId: String?,
        outPoint: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val point = Args.of(outPoint, "outPoint")
        val txid = point.hex("txid", TXID_LENGTH)
        val vout = point.count("vout")
        val entry = entry(managerId)
        val walletBytes = walletIdBytes(walletId)
        val wallet = entry.wallet(walletBytes)
        val lock = trackedLock(managerId, walletBytes, txid, vout)
        val result = entry.manager.identityCredits.resumeTopUpToRecordedRecipient(
            wallet.handle,
            lock,
            entry.manager.mnemonicResolverHandle,
        )
        map(mapOf("identityId" to Marshal.hex(result.identityId), "newBalance" to Marshal.decimal(result.newBalance)))
    }

    /** The tracked lock, then `identityCredits.assignTopUpRecipient(walletHandle, lock, identityId, acknowledgeUnknownConsumption)`. */
    override fun assignTopUpRecipient(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = IdentityArgs.of(args, "args")
            val txid = given.args.hex("outPointTxid", TXID_LENGTH)
            val vout = given.args.count("outPointVout")
            val id = given.args.hex("identityId", ByteLength.IDENTITY_ID)
            val acknowledge = given.bool("acknowledgeUnknownConsumption")
            val entry = entry(managerId)
            val walletBytes = walletIdBytes(walletId)
            val wallet = entry.wallet(walletBytes)
            val lock = trackedLock(managerId, walletBytes, txid, vout)
            entry.manager.identityCredits.assignTopUpRecipient(wallet.handle, lock, id, acknowledge)
            null
        }

    /** `identityCredits.transfer(walletHandle, fromIdentityId, toIdentityId, amount, signerHandle)`. */
    override fun transferCredits(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = Args.of(args, "args")
            val from = given.hex("fromIdentityId", ByteLength.IDENTITY_ID)
            val to = given.hex("toIdentityId", ByteLength.IDENTITY_ID)
            val amount = given.decimal("amount")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            entry.manager.identityCredits.transfer(wallet.handle, from, to, amount, entry.manager.signerHandle)
            null
        }

    /** `identityCredits.transferToAddresses(walletHandle, fromIdentityId, outputs, signerHandle)`. */
    override fun transferCreditsToAddresses(
        managerId: String?,
        walletId: String?,
        fromIdentityId: String?,
        outputs: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val from = identityIdBytes(fromIdentityId, "fromIdentityId")
        val rows = IdentitiesMarshal.fundingInputs(outputs, "outputs")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        Marshal.decimal(
            entry.manager.identityCredits.transferToAddresses(wallet.handle, from, rows, entry.manager.signerHandle),
        )
    }

    /** `identityCredits.withdraw(walletHandle, identityId, amount, toAddress, signerHandle)`. */
    override fun withdrawCredits(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = Args.of(args, "args")
            val id = given.hex("identityId", ByteLength.IDENTITY_ID)
            val amount = given.decimal("amount")
            val toAddress = given.string("toAddress")
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            entry.manager.identityCredits.withdraw(wallet.handle, id, amount, toAddress, entry.manager.signerHandle)
            null
        }

    /** `ManagedPlatformWallet.identityWithdrawals(identityId)`. */
    override fun identityWithdrawals(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val id = identityIdBytes(identityId, "identityId")
            array(wallet(managerId, walletId).identityWithdrawals(id).map { map(IdentitiesMarshal.withdrawal(it)) })
        }

    // ── Keys ───────────────────────────────────────────────────────────

    /** `identityUpdates.update(walletHandle, identityId, addPublicKeys, disablePublicKeyIds, signerHandle)`. */
    override fun updateIdentity(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val given = IdentityArgs.of(args, "args")
        val add = given.identityKeys("addPublicKeys")
        val disable = given.counts("disablePublicKeyIds")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        entry.manager.identityUpdates.update(wallet.handle, id, add, disable, entry.manager.signerHandle)
        null
    }

    /** `identityUpdates.previewKeyLimitsUpdate(walletHandle, identityId, keyId, addBudget, expiresAt)`. */
    override fun previewIdentityKeyLimitsUpdate(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val given = IdentityArgs.of(args, "args")
        val id = given.args.hex("identityId", ByteLength.IDENTITY_ID)
        val keyId = given.args.count("keyId")
        val addBudget = given.optUnsigned("addBudget")
        val expiresAt = given.optUnsigned("expiresAt")
        val wallet = wallet(managerId, walletId)
        val preview = manager(managerId).identityUpdates.previewKeyLimitsUpdate(wallet.handle, id, keyId, addBudget, expiresAt)
        map(IdentitiesMarshal.keyLimitsPreview(preview))
    }

    /** `identityUpdates.updateKeyLimitsAsReviewed(walletHandle, reviewed)`. */
    override fun updateIdentityKeyLimitsAsReviewed(
        managerId: String?,
        walletId: String?,
        preview: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val reviewed = IdentitiesMarshal.keyLimitsPreview(IdentityArgs.of(preview, "preview"))
        val wallet = wallet(managerId, walletId)
        manager(managerId).identityUpdates.updateKeyLimitsAsReviewed(wallet.handle, reviewed)
        null
    }

    /** `Sdk.identities.fetchKeysRemainingBudgets(identityId, keyIds)`, its JSON as entries in key id order. */
    override fun fetchKeysRemainingBudgets(
        managerId: String?,
        identityId: String?,
        keyIds: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = Marshal.present(identityId, "identityId")
        val ids = counts(keyIds, "keyIds")
        val json = entry(managerId).sdk.identities.fetchKeysRemainingBudgets(id, ids)
            ?: throw BridgeException("fetchKeysRemainingBudgets returned no result")
        array(IdentitiesMarshal.remainingBudgets(json).map(::map))
    }

    /** `WalletStorage.hasPrivateKey(publicKeyHex)`. `identityId` and `keyId` are read and not used. */
    override fun hasIdentityPrivateKey(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val publicKey = keyRef(args)
        entry(managerId).walletStorage.hasPrivateKey(Marshal.hex(publicKey))
    }

    /** Not available: the Kotlin SDK has no private-key parser or key check. The arguments are still read first. */
    override fun importIdentityPrivateKey(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        keyRef(args)
        val given = Args.of(args, "args")
        IdentitiesMarshal.keyType(given.count("keyType"), "args.keyType")
        given.string("privateKey")
        throw BridgeException(Unavailable.onAndroid("importIdentityPrivateKey", "private-key parser or key check"))
    }

    /** Not available: KotlinExampleApp forgets no identity private key. The argument is still read first. */
    override fun forgetIdentityPrivateKey(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        keyRef(args)
        throw BridgeException(
            "forgetIdentityPrivateKey is not available on Android: KotlinExampleApp forgets no identity private key",
        )
    }

    /** `WalletStorage.retrievePrivateKey(publicKeyHex)`, as hex; `null` when none is stored. */
    override fun revealIdentityPrivateKey(managerId: String?, publicKey: String?, promise: Promise) = calls.run(promise) {
        val bytes = Marshal.bytes(Marshal.present(publicKey, "publicKey"), "publicKey")
        val privateKey = entry(managerId).walletStorage.retrievePrivateKey(Marshal.hex(bytes))
        try {
            privateKey?.let(Marshal::hex)
        } finally {
            privateKey?.fill(0)
        }
    }

    /** The fields of an `IdentityKeyRef` object, all read; the public key returned. */
    private fun keyRef(args: ReadableMap?): ByteArray {
        val given = Args.of(args, "args")
        given.hex("identityId", ByteLength.IDENTITY_ID)
        given.count("keyId")
        return Marshal.bytes(given.string("publicKey"), "args.publicKey")
    }

    // ── Identity queries ───────────────────────────────────────────────

    /** `Sdk.identities.fetchPublicKeys(identityId)`, its JSON parsed. */
    override fun getIdentityKeys(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val id = Marshal.present(identityId, "identityId")
        entry(managerId).sdk.identities.fetchPublicKeys(id)?.let { json(it) }
    }

    /** `Sdk.identities.fetchContractKeys(identityIds, contractId, purposes, documentType)`, its JSON parsed. */
    override fun getIdentitiesContractKeys(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = IdentityArgs.of(args, "args")
        val identityIds = given.strings("identityIds")
        val contractId = given.args.string("contractId")
        val documentType = given.args.optString("documentType")
        val purposes = given.counts("purposes")
        val text = entry(managerId).sdk.identities.fetchContractKeys(identityIds, contractId, purposes, documentType)
            ?: throw BridgeException("fetchContractKeys returned no result")
        json(text)
    }

    /** `Sdk.identities.fetchNonce(identityId)`. */
    override fun getIdentityNonce(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val id = Marshal.present(identityId, "identityId")
        entry(managerId).sdk.identities.fetchNonce(id)?.let(Marshal::decimal)
    }

    /** `Sdk.identities.fetchContractNonce(identityId, contractId)`. */
    override fun getIdentityContractNonce(
        managerId: String?,
        identityId: String?,
        contractId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = Marshal.present(identityId, "identityId")
        val contract = Marshal.present(contractId, "contractId")
        entry(managerId).sdk.identities.fetchContractNonce(id, contract)?.let(Marshal::decimal)
    }

    /** `Sdk.identities.fetchBalance(identityId)`. */
    override fun getIdentityBalance(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val id = Marshal.present(identityId, "identityId")
        entry(managerId).sdk.identities.fetchBalance(id)?.let(Marshal::decimal)
    }

    /** `Sdk.identities.fetchBalances(identityIds)`, one entry per identity. */
    override fun getIdentitiesBalances(managerId: String?, identityIds: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            val ids = IdentitiesMarshal.strings(Marshal.present(identityIds, "identityIds"), "identityIds")
                .mapIndexed { index, hex -> Marshal.bytes(hex, "identityIds[$index]", ByteLength.IDENTITY_ID) }
            val text = entry(managerId).sdk.identities.fetchBalances(ids)
                ?: throw BridgeException("fetchBalances returned no result")
            array(IdentitiesMarshal.balances(text).map(::map))
        }

    /** `Sdk.identities.fetchBalanceAndRevision(identityId)`, its JSON parsed. */
    override fun getIdentityBalanceAndRevision(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(identityId, "identityId")
            entry(managerId).sdk.identities.fetchBalanceAndRevision(id)?.let { json(it) }
        }

    /** `Sdk.identities.fetchByPublicKeyHash(hashHex)`, its JSON parsed. */
    override fun getIdentityByPublicKeyHash(managerId: String?, publicKeyHash: String?, promise: Promise) =
        calls.run(promise) {
            val hash = Marshal.present(publicKeyHash, "publicKeyHash")
            entry(managerId).sdk.identities.fetchByPublicKeyHash(hash)?.let { json(it) }
        }

    /** `Sdk.identities.fetchByNonUniquePublicKeyHash(hashHex, startAfter)`, its JSON parsed; an empty list for none. */
    override fun getIdentitiesByNonUniquePublicKeyHash(
        managerId: String?,
        publicKeyHash: String?,
        startAfter: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val hash = Marshal.present(publicKeyHash, "publicKeyHash")
        val text = entry(managerId).sdk.identities.fetchByNonUniquePublicKeyHash(hash, startAfter)
        text?.let { json(it) } ?: array(emptyList())
    }

    /** The SDK's JSON as a React Native value. */
    private fun ModuleCalls.json(text: String): Any? = when (val value = IdentitiesMarshal.json(text)) {
        is Map<*, *> -> map(value.mapKeys { it.key.toString() })
        is List<*> -> array(value)
        else -> value
    }

    companion object {
        const val NAME = NativeDashSdkIdentitiesSpec.NAME

        /** A Core transaction id. */
        private const val TXID_LENGTH = 32
    }
}
