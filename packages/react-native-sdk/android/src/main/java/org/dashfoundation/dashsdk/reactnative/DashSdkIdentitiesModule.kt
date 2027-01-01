package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.identity.AddedIdentityKeySet
import org.dashfoundation.dashsdk.identity.identityWithdrawals
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.dashsdk.wallet.acknowledgeUnfinishedAssetLock
import org.dashfoundation.dashsdk.wallet.refreshUnfinishedAssetLocks
import org.dashfoundation.dashsdk.wallet.unfinishedAssetLocks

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
 *
 * Each credit write has a `...WithWaitResult` twin that calls the Kotlin SDK's
 * twin and converts its `WalletWriteResult` or `WalletWriteEvidenceResult`
 * ([BatchMarshal.walletWriteResult], [BatchMarshal.walletWriteEvidence]); it
 * shares its plain form's argument reading and decides nothing about the
 * evidence. A write whose native call is running when [invalidate] cancels it
 * still resolves with its result: the Kotlin SDK hands a completed write back
 * to a cancelled caller (`opReturningCompletedResult`), and nothing here
 * suspends between that return and the settling of the promise.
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
     * `identityRegistration.provisionNewIdentity(walletHandle, mnemonicResolverHandle, withClassicalDashPayKeys)`:
     * the wallet picks and holds the slot and decides the keys. Then
     * `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId)` for each key, as the
     * Kotlin SDK asks its caller to, then `close()`, which zeroes the private keys. If a key cannot
     * be stored or the result cannot be converted, JavaScript never learns the slot: it is given
     * back (`releaseProvisionedIdentitySlot`) before the original error is rethrown.
     */
    override fun provisionNewIdentity(managerId: String?, walletId: String?, options: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val withPair = IdentityArgs.of(options, "options").bool("withClassicalDashPayKeys")
            val entry = entry(managerId)
            val walletBytes = walletIdBytes(walletId)
            val wallet = entry.wallet(walletBytes)
            entry.manager.identityRegistration
                .provisionNewIdentity(wallet.handle, entry.manager.mnemonicResolverHandle, withPair)
                .use { keys ->
                    try {
                        for (key in keys.keys) {
                            entry.walletStorage.storePrivateKey(key.publicKeyHex, key.privateKey, ownerWalletId = walletBytes)
                        }
                        map(
                            mapOf(
                                "identityIndex" to keys.identityIndex,
                                "keys" to keys.registrationRows().map(IdentitiesMarshal::identityKey),
                                "takesClassicalDashPayKeys" to keys.takesClassicalDashPayKeys,
                                "includesClassicalDashPayKeys" to keys.includesClassicalDashPayKeys,
                                "fundingMinimumCredits" to Marshal.decimal(keys.fundingMinimumCredits),
                            ),
                        )
                    } catch (error: Throwable) {
                        // Nothing will be registered at a slot JavaScript never learns: give it back,
                        // also when the call was cancelled, and report the original error.
                        withContext(NonCancellable) {
                            runCatching {
                                entry.manager.identityRegistration.releaseProvisionedIdentitySlot(wallet.handle, keys.identityIndex)
                            }
                        }
                        throw error
                    }
                }
        }

    /** `identityRegistration.releaseProvisionedIdentitySlot(walletHandle, identityIndex)`. */
    override fun releaseProvisionedIdentitySlot(
        managerId: String?,
        walletId: String?,
        identityIndex: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val index = Marshal.count(identityIndex, "identityIndex")
        val wallet = wallet(managerId, walletId)
        manager(managerId).identityRegistration.releaseProvisionedIdentitySlot(wallet.handle, index)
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
     * then `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId, forIdentityId)`;
     * the private key is zeroed. `identityId` is recorded with the key, so that removing the
     * identity from the device deletes it too. `purpose` and `securityLevel` are read and not used: the
     * Kotlin SDK stores a key by its public key alone.
     */
    override fun deriveAndStoreIdentityKey(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = IdentityArgs.of(args, "args")
            val identityIndex = given.args.count("identityIndex")
            val keyId = given.args.count("keyId")
            val keyType = IdentitiesMarshal.keyType(given.args.count("keyType"), "args.keyType")
            IdentitiesMarshal.purpose(given.args.count("purpose"), "args.purpose")
            IdentitiesMarshal.securityLevel(given.args.count("securityLevel"), "args.securityLevel")
            val identityId = given.args.optHex("identityId", ByteLength.IDENTITY_ID)
            val entry = entry(managerId)
            val walletBytes = walletIdBytes(walletId)
            val (privateKey, publicKey) = entry.manager.deriveIdentityKeyPair(
                walletId = walletBytes,
                keyType = keyType,
                identityIndex = identityIndex,
                keyIndex = keyId,
            )
            try {
                entry.walletStorage.storePrivateKey(
                    Marshal.hex(publicKey),
                    privateKey,
                    ownerWalletId = walletBytes,
                    forIdentityId = identityId,
                )
            } finally {
                privateKey.fill(0)
            }
            // The Kotlin SDK returns no derivation path.
            map(mapOf("publicKey" to Marshal.hex(publicKey), "derivationPath" to null))
        }

    /** `identityRegistration.registerWithWalletFunding(walletHandle, amountDuffs, accountIndex, identityIndex, keys, signerHandle, mnemonicResolverHandle)`. */
    override fun registerIdentityWithFunding(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { registerIdentityWithFunding(managerId, walletId, args, wantWaitResult = false) }

    /** [registerIdentityWithFunding] with `identityRegistration.registerWithWalletFundingWithWaitResult`: `WalletWriteResult`. */
    override fun registerIdentityWithFundingWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { registerIdentityWithFunding(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.registerIdentityWithFunding(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val given = IdentityArgs.of(args, "args")
        val amountDuffs = given.args.decimal("amountDuffs")
        val accountIndex = given.args.count("accountIndex")
        val identityIndex = given.args.count("identityIndex")
        val keys = given.identityKeys("keys")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val registration = entry.manager.identityRegistration
        if (!wantWaitResult) {
            return Marshal.hex(
                registration.registerWithWalletFunding(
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
        val written = registration.registerWithWalletFundingWithWaitResult(
            walletHandle = wallet.handle,
            amountDuffs = amountDuffs,
            accountIndex = accountIndex,
            identityIndex = identityIndex,
            keys = keys,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
    }

    /**
     * `identityRegistration.registerFromAccountAddresses(walletHandle, identityIndex, keys, accountIndex, amountCredits)`,
     * which signs with the manager's own signer and mnemonic resolver.
     */
    override fun registerIdentityFromAddresses(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { registerIdentityFromAddresses(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [registerIdentityFromAddresses] with `identityRegistration.registerFromAccountAddressesWithWaitResult`:
     * `WalletWriteResult`.
     */
    override fun registerIdentityFromAddressesWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { registerIdentityFromAddresses(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.registerIdentityFromAddresses(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val given = IdentityArgs.of(args, "args")
        val accountIndex = given.args.count("accountIndex")
        val amountCredits = given.args.decimal("amountCredits")
        val identityIndex = given.args.count("identityIndex")
        val keys = given.identityKeys("keys")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val registration = entry.manager.identityRegistration
        if (!wantWaitResult) {
            return Marshal.hex(
                registration.registerFromAccountAddresses(
                    walletHandle = wallet.handle,
                    identityIndex = identityIndex,
                    keys = keys,
                    accountIndex = accountIndex,
                    amountCredits = amountCredits,
                ),
            )
        }
        val written = registration.registerFromAccountAddressesWithWaitResult(
            walletHandle = wallet.handle,
            identityIndex = identityIndex,
            keys = keys,
            accountIndex = accountIndex,
            amountCredits = amountCredits,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
    }

    /** `PlatformWalletManager.trackedIdentityRecoveryAssetLocks(walletId)`. */
    override fun trackedAssetLocks(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val walletBytes = walletIdBytes(walletId)
        array(manager(managerId).trackedIdentityRecoveryAssetLocks(walletBytes).map(IdentitiesMarshal::trackedAssetLock))
    }

    /** `ManagedPlatformWallet.unfinishedAssetLocks()`. */
    override fun unfinishedAssetLocks(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        array(wallet(managerId, walletId).unfinishedAssetLocks().map { map(IdentitiesMarshal.unfinishedAssetLock(it)) })
    }

    /** `ManagedPlatformWallet.refreshUnfinishedAssetLocks()`. */
    override fun refreshUnfinishedAssetLocks(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val refresh = wallet(managerId, walletId).refreshUnfinishedAssetLocks()
            map(mapOf("readFailed" to refresh.readFailed.toDouble(), "notServed" to refresh.notServed.toDouble()))
        }

    /** `ManagedPlatformWallet.acknowledgeUnfinishedAssetLock(outPoint)`. Which lock it takes is Rust's to say. */
    override fun acknowledgeUnfinishedAssetLock(
        managerId: String?,
        walletId: String?,
        outPoint: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val lock = IdentitiesMarshal.builtOutPoint(Args.of(outPoint, "outPoint"))
        wallet(managerId, walletId).acknowledgeUnfinishedAssetLock(lock)
        null
    }

    /**
     * The lock of the outpoint in `trackedIdentityRecoveryAssetLocks(walletId)`, then
     * `identityRegistration.resumeWithExistingAssetLock(walletHandle, lock, keySet.identityIndex,
     * RegistrationKeySet(keySet.identityIndex, keySet.keys), signerHandle, mnemonicResolverHandle)`:
     * the call's one slot goes to both parameters. This module checks nothing: the wallet refuses
     * a slot that is not the lock's (code 114) and keys not derived at it (code 115) before the
     * lock is used, for every host.
     */
    override fun resumeIdentityWithAssetLock(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { resumeIdentityWithAssetLock(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [resumeIdentityWithAssetLock] with `identityRegistration.resumeWithExistingAssetLockWithWaitResult`:
     * `WalletWriteResult`.
     */
    override fun resumeIdentityWithAssetLockWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { resumeIdentityWithAssetLock(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.resumeIdentityWithAssetLock(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val given = IdentityArgs.of(args, "args")
        val txid = given.args.txid("outPointTxid")
        val vout = given.args.count("outPointVout")
        val keySet = IdentitiesMarshal.registrationKeySet(given.obj("keySet"))
        val entry = entry(managerId)
        val walletBytes = walletIdBytes(walletId)
        val wallet = entry.wallet(walletBytes)
        val lock = trackedLock(managerId, walletBytes, txid, vout)
        val registration = entry.manager.identityRegistration
        if (!wantWaitResult) {
            return Marshal.hex(
                registration.resumeWithExistingAssetLock(
                    walletHandle = wallet.handle,
                    lock = lock,
                    identityIndex = keySet.identityIndex,
                    keys = keySet,
                    signerHandle = entry.manager.signerHandle,
                    coreSignerHandle = entry.manager.mnemonicResolverHandle,
                ),
            )
        }
        val written = registration.resumeWithExistingAssetLockWithWaitResult(
            walletHandle = wallet.handle,
            lock = lock,
            identityIndex = keySet.identityIndex,
            keys = keySet,
            signerHandle = entry.manager.signerHandle,
            coreSignerHandle = entry.manager.mnemonicResolverHandle,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
    }

    // ── Identities on the device ───────────────────────────────────────

    /** The wallet's rows of `DashDatabase.identityDao().observeByWallet(walletId)`, their current value. */
    override fun storedIdentities(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val database = entry(managerId).database
        val rows = database.identityDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map { map(IdentitiesMarshal.storedIdentity(it, database.dpnsNameDao().ownedMainName(it))) })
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

    /** `Sdk.identities.fetch(identityId)`, its JSON text unchanged; `null` when there is none. */
    override fun fetchIdentity(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val id = Marshal.present(identityId, "identityId")
        entry(managerId).sdk.identities.fetch(id)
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

    /**
     * `PlatformWalletManager.removeIdentityFromDevice(identityId)` of the manager named. The
     * Kotlin SDK refuses an identity stored for another network than the manager's.
     */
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
    ) = calls.run(promise) { topUpIdentityFromAddresses(managerId, walletId, identityId, inputs, wantWaitResult = false) }

    /** [topUpIdentityFromAddresses] with `identityCredits.topUpIdentityFromAddressesWithWaitResult`: `WalletWriteResult`. */
    override fun topUpIdentityFromAddressesWithWaitResult(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        inputs: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) { topUpIdentityFromAddresses(managerId, walletId, identityId, inputs, wantWaitResult = true) }

    private suspend fun ModuleCalls.topUpIdentityFromAddresses(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        inputs: ReadableArray?,
        wantWaitResult: Boolean,
    ): Any {
        val id = identityIdBytes(identityId, "identityId")
        val fundingInputs = IdentitiesMarshal.fundingInputs(inputs, "inputs")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            return Marshal.decimal(
                credits.topUpIdentityFromAddresses(
                    wallet.handle,
                    id,
                    fundingInputs,
                    entry.manager.signerHandle,
                ),
            )
        }
        val written = credits.topUpIdentityFromAddressesWithWaitResult(
            wallet.handle,
            id,
            fundingInputs,
            entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
    }

    /**
     * `identityCredits.topUpIdentityFromAccountAddresses(walletHandle, identityId, accountIndex, amountCredits, feeReserveCredits)`,
     * which signs with the manager's own signer and mnemonic resolver. An omitted reserve is 0, Rust's own minimum.
     */
    override fun topUpIdentityFromAccountAddresses(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { topUpIdentityFromAccountAddresses(managerId, walletId, identityId, args, wantWaitResult = false) }

    /**
     * [topUpIdentityFromAccountAddresses] with `identityCredits.topUpIdentityFromAccountAddressesWithWaitResult`:
     * `WalletWriteResult`.
     */
    override fun topUpIdentityFromAccountAddressesWithWaitResult(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { topUpIdentityFromAccountAddresses(managerId, walletId, identityId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.topUpIdentityFromAccountAddresses(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val id = identityIdBytes(identityId, "identityId")
        val given = IdentityArgs.of(args, "args")
        val accountIndex = given.args.count("accountIndex")
        val amountCredits = given.args.decimal("amountCredits")
        val feeReserveCredits = given.optDecimal("feeReserveCredits") ?: 0L
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            return Marshal.decimal(
                credits.topUpIdentityFromAccountAddresses(
                    walletHandle = wallet.handle,
                    identityId = id,
                    accountIndex = accountIndex,
                    amountCredits = amountCredits,
                    feeReserveCredits = feeReserveCredits,
                ),
            )
        }
        val written = credits.topUpIdentityFromAccountAddressesWithWaitResult(
            walletHandle = wallet.handle,
            identityId = id,
            accountIndex = accountIndex,
            amountCredits = amountCredits,
            feeReserveCredits = feeReserveCredits,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
    }

    /** `identityCredits.topUpFromCore(walletHandle, identityId, amountDuffs, accountIndex, mnemonicResolverHandle)`. */
    override fun topUpIdentityFromCore(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { topUpIdentityFromCore(managerId, walletId, identityId, args, wantWaitResult = false) }

    /** [topUpIdentityFromCore] with `identityCredits.topUpFromCoreWithWaitResult`: `WalletWriteResult`. */
    override fun topUpIdentityFromCoreWithWaitResult(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { topUpIdentityFromCore(managerId, walletId, identityId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.topUpIdentityFromCore(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val id = identityIdBytes(identityId, "identityId")
        val given = Args.of(args, "args")
        val amountDuffs = given.decimal("amountDuffs")
        val accountIndex = given.count("accountIndex")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            return Marshal.decimal(
                credits.topUpFromCore(
                    wallet.handle,
                    id,
                    amountDuffs,
                    accountIndex,
                    entry.manager.mnemonicResolverHandle,
                ),
            )
        }
        val written = credits.topUpFromCoreWithWaitResult(
            wallet.handle,
            id,
            amountDuffs,
            accountIndex,
            entry.manager.mnemonicResolverHandle,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
    }

    /** The tracked lock, then `identityCredits.resumeTopUpWithExistingAssetLock(walletHandle, identityId, lock, mnemonicResolverHandle)`. */
    override fun resumeTopUpWithAssetLock(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        outPoint: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { resumeTopUpWithAssetLock(managerId, walletId, identityId, outPoint, wantWaitResult = false) }

    /** [resumeTopUpWithAssetLock] with `identityCredits.resumeTopUpWithExistingAssetLockWithWaitResult`: `WalletWriteResult`. */
    override fun resumeTopUpWithAssetLockWithWaitResult(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        outPoint: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { resumeTopUpWithAssetLock(managerId, walletId, identityId, outPoint, wantWaitResult = true) }

    private suspend fun ModuleCalls.resumeTopUpWithAssetLock(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        outPoint: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val id = identityIdBytes(identityId, "identityId")
        val point = Args.of(outPoint, "outPoint")
        val txid = point.txid("txid")
        val vout = point.count("vout")
        val entry = entry(managerId)
        val walletBytes = walletIdBytes(walletId)
        val wallet = entry.wallet(walletBytes)
        val lock = trackedLock(managerId, walletBytes, txid, vout)
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            return Marshal.decimal(
                credits.resumeTopUpWithExistingAssetLock(
                    wallet.handle,
                    id,
                    lock,
                    entry.manager.mnemonicResolverHandle,
                ),
            )
        }
        val written = credits.resumeTopUpWithExistingAssetLockWithWaitResult(
            wallet.handle,
            id,
            lock,
            entry.manager.mnemonicResolverHandle,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
    }

    /** The tracked lock, then `identityCredits.resumeTopUpToRecordedRecipient(walletHandle, lock, mnemonicResolverHandle)`. */
    override fun resumeTopUpToRecordedRecipient(
        managerId: String?,
        walletId: String?,
        outPoint: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { resumeTopUpToRecordedRecipient(managerId, walletId, outPoint, wantWaitResult = false) }

    /**
     * [resumeTopUpToRecordedRecipient] with `identityCredits.resumeTopUpToRecordedRecipientWithWaitResult`:
     * `WalletWriteResult`.
     */
    override fun resumeTopUpToRecordedRecipientWithWaitResult(
        managerId: String?,
        walletId: String?,
        outPoint: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { resumeTopUpToRecordedRecipient(managerId, walletId, outPoint, wantWaitResult = true) }

    private suspend fun ModuleCalls.resumeTopUpToRecordedRecipient(
        managerId: String?,
        walletId: String?,
        outPoint: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any {
        val point = Args.of(outPoint, "outPoint")
        val txid = point.txid("txid")
        val vout = point.count("vout")
        val entry = entry(managerId)
        val walletBytes = walletIdBytes(walletId)
        val wallet = entry.wallet(walletBytes)
        val lock = trackedLock(managerId, walletBytes, txid, vout)
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            val result = credits.resumeTopUpToRecordedRecipient(
                wallet.handle,
                lock,
                entry.manager.mnemonicResolverHandle,
            )
            return map(mapOf("identityId" to Marshal.hex(result.identityId), "newBalance" to Marshal.decimal(result.newBalance)))
        }
        val written = credits.resumeTopUpToRecordedRecipientWithWaitResult(
            wallet.handle,
            lock,
            entry.manager.mnemonicResolverHandle,
        )
        val paid = mapOf(
            "identityId" to Marshal.hex(written.value.identityId),
            "newBalance" to Marshal.decimal(written.value.newBalance),
        )
        return map(BatchMarshal.walletWriteResult(paid, written.evidence))
    }

    /** The tracked lock, then `identityCredits.assignTopUpRecipient(walletHandle, lock, identityId, acknowledgeUnknownConsumption)`. */
    override fun assignTopUpRecipient(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = IdentityArgs.of(args, "args")
            val txid = given.args.txid("outPointTxid")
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
        calls.run(promise) { transferCredits(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [transferCredits] with `identityCredits.transferWithWaitResult`: the `WalletWriteEvidenceResult` alone, as the
     * plain form returns nothing.
     */
    override fun transferCreditsWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { transferCredits(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.transferCredits(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = Args.of(args, "args")
        val from = given.hex("fromIdentityId", ByteLength.IDENTITY_ID)
        val to = given.hex("toIdentityId", ByteLength.IDENTITY_ID)
        val amount = given.decimal("amount")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            credits.transfer(wallet.handle, from, to, amount, entry.manager.signerHandle)
            return null
        }
        val evidence = credits.transferWithWaitResult(wallet.handle, from, to, amount, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `identityCredits.transferToDestinations(walletHandle, fromIdentityId, destinations, signerHandle)`. */
    override fun transferCreditsToAddresses(
        managerId: String?,
        walletId: String?,
        fromIdentityId: String?,
        destinations: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) { transferCreditsToAddresses(managerId, walletId, fromIdentityId, destinations, wantWaitResult = false) }

    /** [transferCreditsToAddresses] with `identityCredits.transferToDestinationsWithWaitResult`: `WalletWriteResult`. */
    override fun transferCreditsToAddressesWithWaitResult(
        managerId: String?,
        walletId: String?,
        fromIdentityId: String?,
        destinations: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) { transferCreditsToAddresses(managerId, walletId, fromIdentityId, destinations, wantWaitResult = true) }

    private suspend fun ModuleCalls.transferCreditsToAddresses(
        managerId: String?,
        walletId: String?,
        fromIdentityId: String?,
        destinations: ReadableArray?,
        wantWaitResult: Boolean,
    ): Any {
        val from = identityIdBytes(fromIdentityId, "fromIdentityId")
        val rows = IdentitiesMarshal.destinationCredits(destinations, "destinations")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            return Marshal.decimal(credits.transferToDestinations(wallet.handle, from, rows, entry.manager.signerHandle))
        }
        val written = credits.transferToDestinationsWithWaitResult(wallet.handle, from, rows, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteResult(Marshal.decimal(written.value), written.evidence))
    }

    /** `identityCredits.withdraw(walletHandle, identityId, amount, toAddress, signerHandle)`. */
    override fun withdrawCredits(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { withdrawCredits(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [withdrawCredits] with `identityCredits.withdrawWithWaitResult`: the `WalletWriteEvidenceResult` alone, as the
     * plain form returns nothing.
     */
    override fun withdrawCreditsWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { withdrawCredits(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.withdrawCredits(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = Args.of(args, "args")
        val id = given.hex("identityId", ByteLength.IDENTITY_ID)
        val amount = given.decimal("amount")
        val toAddress = given.string("toAddress")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val credits = entry.manager.identityCredits
        if (!wantWaitResult) {
            credits.withdraw(wallet.handle, id, amount, toAddress, entry.manager.signerHandle)
            return null
        }
        val evidence = credits.withdrawWithWaitResult(wallet.handle, id, amount, toAddress, entry.manager.signerHandle)
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `ManagedPlatformWallet.identityWithdrawals(identityId)`. */
    override fun identityWithdrawals(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val id = identityIdBytes(identityId, "identityId")
            array(wallet(managerId, walletId).identityWithdrawals(id).map { map(IdentitiesMarshal.withdrawal(it)) })
        }

    // ── Keys ───────────────────────────────────────────────────────────

    /** `identityRegistration.identityNeedsClassicalDashPayKeys(walletHandle, identityId)`. */
    override fun identityNeedsClassicalDashPayKeys(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val wallet = wallet(managerId, walletId)
        manager(managerId).identityRegistration.identityNeedsClassicalDashPayKeys(wallet.handle, id)
    }

    /**
     * `identityRegistration.classicalDashPayKeys(walletHandle, mnemonicResolverHandle, identityId)`,
     * then [storeAddedKeys].
     */
    override fun prepareClassicalDashPayKeys(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val entry = entry(managerId)
        val walletBytes = walletIdBytes(walletId)
        val wallet = entry.wallet(walletBytes)
        val keys = entry.manager.identityRegistration
            .classicalDashPayKeys(wallet.handle, entry.manager.mnemonicResolverHandle, id)
        storeAddedKeys(entry, walletBytes, id, keys)
    }

    /** `identityRegistration.identityNeedsKeyExchangeKeys(walletHandle, identityId)`. */
    override fun identityNeedsKeyExchangeKeys(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val wallet = wallet(managerId, walletId)
        manager(managerId).identityRegistration.identityNeedsKeyExchangeKeys(wallet.handle, id)
    }

    /**
     * `identityRegistration.keyExchangeKeys(walletHandle, mnemonicResolverHandle, identityId)`, then
     * [storeAddedKeys], as for the classical keys.
     */
    override fun prepareKeyExchangeKeys(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = identityIdBytes(identityId, "identityId")
        val entry = entry(managerId)
        val walletBytes = walletIdBytes(walletId)
        val wallet = entry.wallet(walletBytes)
        val keys = entry.manager.identityRegistration
            .keyExchangeKeys(wallet.handle, entry.manager.mnemonicResolverHandle, id)
        storeAddedKeys(entry, walletBytes, id, keys)
    }

    /**
     * `WalletStorage.storePrivateKey(publicKeyHex, privateKey, ownerWalletId, forIdentityId)` for
     * each of [keys], as the Kotlin SDK asks its caller to, then `close()`, which zeroes the private
     * keys. The rows are those `updateIdentity` takes as `addPublicKeys`.
     */
    private suspend fun ModuleCalls.storeAddedKeys(
        entry: ManagerEntry,
        walletBytes: ByteArray,
        identityId: ByteArray,
        keys: AddedIdentityKeySet,
    ) =
        keys.use {
            for (key in it.keys) {
                entry.walletStorage.storePrivateKey(
                    key.publicKeyHex,
                    key.privateKey,
                    ownerWalletId = walletBytes,
                    forIdentityId = identityId,
                )
            }
            array(it.identityUpdateRows().map { row -> map(IdentitiesMarshal.identityKey(row)) })
        }

    /**
     * `identityUpdates.update(walletHandle, identityId, addPublicKeys, disablePublicKeyIds, signerHandle,
     * externalKeyIds)`.
     */
    override fun updateIdentity(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { updateIdentity(managerId, walletId, identityId, args, wantWaitResult = false) }

    /**
     * [updateIdentity] with `identityUpdates.updateWithWaitResult`: the `WalletWriteEvidenceResult` alone, as the
     * plain form returns nothing.
     */
    override fun updateIdentityWithWaitResult(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { updateIdentity(managerId, walletId, identityId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.updateIdentity(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val id = identityIdBytes(identityId, "identityId")
        val given = IdentityArgs.of(args, "args")
        val add = given.identityKeys("addPublicKeys")
        val external = given.optCounts("externalKeyIds")
        val disable = given.counts("disablePublicKeyIds")
        val entry = entry(managerId)
        val wallet = entry.wallet(walletIdBytes(walletId))
        val updates = entry.manager.identityUpdates
        if (!wantWaitResult) {
            updates.update(wallet.handle, id, add, disable, entry.manager.signerHandle, external)
            return null
        }
        val evidence = updates.updateWithWaitResult(wallet.handle, id, add, disable, entry.manager.signerHandle, external)
        return map(BatchMarshal.walletWriteEvidence(evidence))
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
    ) = calls.run(promise) { updateIdentityKeyLimitsAsReviewed(managerId, walletId, preview, wantWaitResult = false) }

    /**
     * [updateIdentityKeyLimitsAsReviewed] with `identityUpdates.updateKeyLimitsAsReviewedWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun updateIdentityKeyLimitsAsReviewedWithWaitResult(
        managerId: String?,
        walletId: String?,
        preview: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { updateIdentityKeyLimitsAsReviewed(managerId, walletId, preview, wantWaitResult = true) }

    private suspend fun ModuleCalls.updateIdentityKeyLimitsAsReviewed(
        managerId: String?,
        walletId: String?,
        preview: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val reviewed = IdentitiesMarshal.keyLimitsPreview(IdentityArgs.of(preview, "preview"))
        val wallet = wallet(managerId, walletId)
        val updates = manager(managerId).identityUpdates
        if (!wantWaitResult) {
            updates.updateKeyLimitsAsReviewed(wallet.handle, reviewed)
            return null
        }
        return map(BatchMarshal.walletWriteEvidence(updates.updateKeyLimitsAsReviewedWithWaitResult(wallet.handle, reviewed)))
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

    /** `WalletStorage.hasPrivateKey(publicKeyHex)`. */
    override fun hasIdentityPrivateKey(managerId: String?, publicKey: String?, promise: Promise) = calls.run(promise) {
        val bytes = Marshal.bytes(Marshal.present(publicKey, "publicKey"), "publicKey")
        entry(managerId).walletStorage.hasPrivateKey(Marshal.hex(bytes))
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

    // ── Identity queries ───────────────────────────────────────────────
    //
    // A raw result is the Kotlin SDK's JSON text, passed on unchanged: parsed, its
    // 64-bit numbers would reach JavaScript as doubles.

    /** `Sdk.identities.fetchPublicKeys(identityId)`, its JSON text. */
    override fun getIdentityKeys(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val id = Marshal.present(identityId, "identityId")
        entry(managerId).sdk.identities.fetchPublicKeys(id)
    }

    /** `Sdk.identities.fetchContractKeys(identityIds, contractId, purposes, documentType)`, its JSON text. */
    override fun getIdentitiesContractKeys(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = IdentityArgs.of(args, "args")
        val identityIds = given.strings("identityIds")
        val contractId = given.args.string("contractId")
        val documentType = given.args.optString("documentType")
        val purposes = given.counts("purposes")
        entry(managerId).sdk.identities.fetchContractKeys(identityIds, contractId, purposes, documentType)
            ?: throw BridgeException("fetchContractKeys returned no result")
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

    /** `Sdk.identities.fetchBalanceAndRevision(identityId)`, its JSON text. */
    override fun getIdentityBalanceAndRevision(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val id = Marshal.present(identityId, "identityId")
            entry(managerId).sdk.identities.fetchBalanceAndRevision(id)
        }

    /** `Sdk.identities.fetchByPublicKeyHash(hashHex)`, its JSON text. */
    override fun getIdentityByPublicKeyHash(managerId: String?, publicKeyHash: String?, promise: Promise) =
        calls.run(promise) {
            val hash = Marshal.present(publicKeyHash, "publicKeyHash")
            entry(managerId).sdk.identities.fetchByPublicKeyHash(hash)
        }

    /** `Sdk.identities.fetchByNonUniquePublicKeyHash(hashHex, startAfter)`, its JSON text; `null` for no result. */
    override fun getIdentitiesByNonUniquePublicKeyHash(
        managerId: String?,
        publicKeyHash: String?,
        startAfter: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val hash = Marshal.present(publicKeyHash, "publicKeyHash")
        entry(managerId).sdk.identities.fetchByNonUniquePublicKeyHash(hash, startAfter)
    }

    companion object {
        const val NAME = NativeDashSdkIdentitiesSpec.NAME
    }
}
