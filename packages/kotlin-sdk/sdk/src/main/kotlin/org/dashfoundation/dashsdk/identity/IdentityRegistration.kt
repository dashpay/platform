package org.dashfoundation.dashsdk.identity

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteResult
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult
import org.dashfoundation.dashsdk.wallet.opWithCleanupOnCancellation

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.credits.FundingInput
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.handbackFailure as nativeHandbackFailure
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.ContestedDpnsNamesNativeResult
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.ffi.P2pqkhFundingNative
import org.dashfoundation.dashsdk.ffi.IdentityRegistrationNativeResult
import org.dashfoundation.dashsdk.ffi.TokensNative
import org.dashfoundation.dashsdk.tokens.translateManagedIdentityNotFoundToZero
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock

/**
 * The `IdentityNative.resumeIdentityWithExistingAssetLock` call, a seam for the JVM tests.
 * [waitResultOut] is null, or a one-element array that receives the write's evidence.
 */
internal fun interface ResumeIdentityNativeCall {
    fun call(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        consumeInvitationVoucher: Boolean,
        waitResultOut: Array<String?>?,
    ): IdentityRegistrationNativeResult
}

/** The `IdentityNative.registerIdentityWithFunding` call, a seam for the JVM tests. */
internal fun interface RegisterWithFundingNativeCall {
    fun call(
        walletHandle: Long,
        amountDuffs: Long,
        accountIndex: Int,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray
}

internal fun interface ClaimInvitationNativeCall {
    fun call(
        walletHandle: Long,
        uri: String,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        nowUnix: Long,
        waitResultOut: Array<String?>?,
    ): IdentityRegistrationNativeResult
}

internal fun interface SyncContestedDpnsNativeCall {
    fun call(walletHandle: Long, identityId: ByteArray): Int
}

internal fun interface ManagedIdentityLookupNativeCall {
    fun call(walletHandle: Long, identityId: ByteArray): Long
}

/**
 * Releases a managed-identity handle. Takes a primitive `Long`: a
 * `(Long) -> Unit` would box the handle for `Function1.invoke`, and on the
 * way out of a paid registration that allocation could replace the handback
 * error and leave the handle unreleased.
 */
internal fun interface ManagedIdentityDestroyCall {
    fun destroy(handle: Long)
}

internal fun interface CachedContestedDpnsNativeCall {
    fun call(identityHandle: Long): ContestedDpnsNamesNativeResult
}

/** The `IdentityNative.newIdentityKeys` call, a seam for the JVM tests. */
internal fun interface NewIdentityKeysNativeCall {
    fun call(walletHandle: Long, resolverHandle: Long, identityIndex: Int): ByteArray
}

/** The `IdentityNative.provisionNewIdentity` call, a seam for the JVM tests. */
internal fun interface ProvisionNewIdentityNativeCall {
    fun call(walletHandle: Long, resolverHandle: Long, withClassicalDashPayKeys: Boolean): ByteArray
}

/** The `IdentityNative.releaseProvisionedIdentitySlot` call, a seam for the JVM tests. */
internal fun interface ReleaseProvisionedIdentitySlotNativeCall {
    fun call(walletHandle: Long, identityIndex: Int): Boolean
}

/** The `IdentityNative.newIdentityFundingMinimum` call, a seam for the JVM tests. */
internal fun interface NewIdentityFundingMinimumNativeCall {
    fun call(walletHandle: Long, includeDashpayKeys: Boolean): Long
}

/** The `IdentityNative.newIdentityTakesClassicalDashPayKeys` call, a seam for the JVM tests. */
internal fun interface NewIdentityTakesClassicalDashPayKeysNativeCall {
    fun call(walletHandle: Long): Boolean
}

/**
 * The `IdentityNative.keyExchangeKeys` or `IdentityNative.classicalDashPayKeys`
 * call, a seam for the JVM tests.
 */
internal fun interface AddedIdentityKeysNativeCall {
    fun call(walletHandle: Long, resolverHandle: Long, identityId: ByteArray): ByteArray
}

/**
 * The `IdentityNative.identityNeedsKeyExchangeKeys` or
 * `IdentityNative.identityNeedsClassicalDashPayKeys` call, a seam for the JVM
 * tests.
 */
internal fun interface IdentityNeedsKeysNativeCall {
    fun call(walletHandle: Long, identityId: ByteArray): Boolean
}

/** The `IdentityNative.registerIdentityFromAddresses` call, a seam for the JVM tests. */
internal fun interface RegisterFromAddressesNativeCall {
    fun call(
        walletHandle: Long,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        inputsBlob: ByteArray,
    ): ByteArray
}

/** The `IdentityNative.registerIdentityFromAddressesAuto` call, a seam for the JVM tests. */
internal fun interface RegisterFromAddressesAutoNativeCall {
    fun call(
        walletHandle: Long,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
    ): ByteArray
}

/** The `IdentityNative.registerDpnsName` call, a seam for the JVM tests. */
internal fun interface RegisterDpnsNameNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        label: String,
        maxContestFund: Long,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String
}

/** The `P2pqkhFundingNative.registerIdentity` call, a seam for the JVM tests. */
internal fun interface RegisterFromAccountAddressesNativeCall {
    fun call(
        walletHandle: Long,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        resolverHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray
}

/**
 * Thin wrapper over the identity JNI surface (`IdentityNative`) — port of
 * the identity-registration slice of `ManagedPlatformWallet.swift`.
 *
 * Every method is a single FFI call marshalled onto [Dispatchers.IO] and
 * routed through [mapNativeErrors]; no orchestration lives here (see
 * `packages/kotlin-sdk/CLAUDE.md`). The handles are supplied by the caller
 * — `PlatformWalletManager` owns the `signerHandle` /
 * `mnemonicResolverHandle`, and `ManagedPlatformWallet` owns the wallet
 * handle.
 *
 * A registration whose `_with_wait_result` C function the reference Swift
 * app calls has a `...WithWaitResult` form beside its plain one, as Swift's
 * `ManagedPlatformWallet` has: the same call, refusing, failing and
 * succeeding exactly as the plain form does, that also hands back the
 * evidence of its waits beside the identity id ([WalletWriteResult]). The
 * plain form asks for none and reads none. A returned result means the
 * identity was registered; a thrown error is the plain form's, and does not
 * by itself mean that nothing was sent: read its payment class
 * ([DashSdkError.delivery], [DashSdkError.isRetryable]) and resolve the
 * wallet's pending operation
 * ([pendingOperations][org.dashfoundation.dashsdk.wallet.pendingOperations])
 * before registering again.
 *
 * The native call cannot observe cancellation, so a registration can complete
 * after its caller was cancelled. Every registration, plain form and twin
 * alike, then still returns the identity id to the immediate caller
 * ([opReturningCompletedResult][org.dashfoundation.dashsdk.wallet.opReturningCompletedResult]);
 * the calling coroutine stays cancelled, so record the id before suspending
 * again.
 */
class IdentityRegistration internal constructor(
    private val gate: org.dashfoundation.dashsdk.wallet.TeardownGate? = null,
    private val resumeNative: ResumeIdentityNativeCall =
        ResumeIdentityNativeCall(IdentityNative::resumeIdentityWithExistingAssetLock),
    private val claimInvitationNative: ClaimInvitationNativeCall =
        ClaimInvitationNativeCall(
            org.dashfoundation.dashsdk.ffi.DashpayNative::claimInvitationV2,
        ),
    private val destroyManagedIdentity: ManagedIdentityDestroyCall =
        ManagedIdentityDestroyCall(TokensNative::managedIdentityDestroy),
    private val syncContestedDpnsNative: SyncContestedDpnsNativeCall =
        SyncContestedDpnsNativeCall(IdentityNative::syncContestedDpnsNames),
    private val managedIdentityLookupNative: ManagedIdentityLookupNativeCall =
        ManagedIdentityLookupNativeCall(TokensNative::getManagedIdentity),
    private val cachedContestedDpnsNative: CachedContestedDpnsNativeCall =
        CachedContestedDpnsNativeCall(TokensNative::managedIdentityContestedDpnsNames),
    private val handbackFailure: (String, Throwable) -> DashSdkError = ::nativeHandbackFailure,
    private val newIdentityKeysNative: NewIdentityKeysNativeCall =
        NewIdentityKeysNativeCall(IdentityNative::newIdentityKeys),
    private val newIdentityFundingMinimumNative: NewIdentityFundingMinimumNativeCall =
        NewIdentityFundingMinimumNativeCall(IdentityNative::newIdentityFundingMinimum),
    private val newIdentityTakesClassicalDashPayKeysNative: NewIdentityTakesClassicalDashPayKeysNativeCall =
        NewIdentityTakesClassicalDashPayKeysNativeCall(IdentityNative::newIdentityTakesClassicalDashPayKeys),
    private val keyExchangeKeysNative: AddedIdentityKeysNativeCall =
        AddedIdentityKeysNativeCall(IdentityNative::keyExchangeKeys),
    private val identityNeedsKeyExchangeKeysNative: IdentityNeedsKeysNativeCall =
        IdentityNeedsKeysNativeCall(IdentityNative::identityNeedsKeyExchangeKeys),
    private val classicalDashPayKeysNative: AddedIdentityKeysNativeCall =
        AddedIdentityKeysNativeCall(IdentityNative::classicalDashPayKeys),
    private val identityNeedsClassicalDashPayKeysNative: IdentityNeedsKeysNativeCall =
        IdentityNeedsKeysNativeCall(IdentityNative::identityNeedsClassicalDashPayKeys),
    private val registerFromAddressesNative: RegisterFromAddressesNativeCall =
        RegisterFromAddressesNativeCall(IdentityNative::registerIdentityFromAddresses),
    private val registerFromAddressesAutoNative: RegisterFromAddressesAutoNativeCall =
        RegisterFromAddressesAutoNativeCall(IdentityNative::registerIdentityFromAddressesAuto),
    private val registerFromAccountAddressesNative: RegisterFromAccountAddressesNativeCall =
        RegisterFromAccountAddressesNativeCall(P2pqkhFundingNative::registerIdentity),
    /**
     * The owning manager's signer handle, read inside [gate]: the manager
     * closes that signer only after the gate has drained, so a call holding
     * the gate can never borrow a freed one. Null for a facade without a manager.
     */
    private val managerSignerHandle: (() -> Long)? = null,
    /** The owning manager's mnemonic resolver handle, read as [managerSignerHandle] is. */
    private val managerMnemonicResolverHandle: (() -> Long)? = null,
    private val provisionNewIdentityNative: ProvisionNewIdentityNativeCall =
        ProvisionNewIdentityNativeCall(IdentityNative::provisionNewIdentity),
    private val releaseProvisionedIdentitySlotNative: ReleaseProvisionedIdentitySlotNativeCall =
        ReleaseProvisionedIdentitySlotNativeCall(IdentityNative::releaseProvisionedIdentitySlot),
    private val registerWithFundingNative: RegisterWithFundingNativeCall =
        RegisterWithFundingNativeCall(IdentityNative::registerIdentityWithFunding),
    private val registerDpnsNameNative: RegisterDpnsNameNativeCall =
        RegisterDpnsNameNativeCall(IdentityNative::registerDpnsName),
) {

    /** One canonical network sync followed by one fresh cached snapshot. */
    data class ContestedDpnsSnapshot(
        val labels: List<String>,
        val refreshedCount: Int,
    )

    /**
     * Fetch every unresolved contested DPNS label for [identityId] in one
     * shared Rust operation, then read the full-replacement cache through a
     * newly-owned managed-identity handle. Resolved contests disappear; no
     * local-label probing or host-side limit is applied.
     *
     * Android persistence does not yet store contested labels: this snapshot
     * is process-local and callers must sync again after restart. The existing
     * persistence schema version is reserved for invitation work, so this API
     * deliberately does not overload it with a conflicting field.
     */
    suspend fun contestedDpnsNames(
        walletHandle: Long,
        identityId: ByteArray,
    ): ContestedDpnsSnapshot = gate.op {
        require(identityId.size == 32) {
            "identityId must be exactly 32 bytes, got ${identityId.size}"
        }
        val refreshedCount = mapNativeErrors {
            syncContestedDpnsNative.call(walletHandle, identityId)
        }
        // The native side reports an unmanaged identity as a platform-wallet
        // NotFound error, not a zero handle; translate the raw code back to
        // the zero-handle signal so the intended, caller-facing message below
        // is what actually surfaces (dashpay/platform#4060).
        val identityHandle = mapNativeErrors {
            translateManagedIdentityNotFoundToZero {
                managedIdentityLookupNative.call(walletHandle, identityId)
            }
        }
        if (identityHandle == 0L) {
            throw DashSdkError.NotFound("identity is not managed by this wallet")
        }
        try {
            val cached = mapNativeErrors {
                cachedContestedDpnsNative.call(identityHandle)
            }
            ContestedDpnsSnapshot(
                labels = cached.labels.toList(),
                refreshedCount = refreshedCount,
            )
        } finally {
            destroyManagedIdentity.destroy(identityHandle)
        }
    }

    /**
     * Resume identity registration from [lock]'s exact persisted outpoint.
     * Rust owns rebroadcast/proof/status decisions; Kotlin never builds a
     * replacement funding transaction. Generic recovery cannot consume an
     * invitation voucher.
     *
     * [keys] carries the rich registration rows and the HD slot that derived
     * them: the new identity's own keys as [newIdentityKeys] returns them,
     * **without** the DashPay pair. An already-spent asset lock funds the key
     * count it was built for, so growing the transition it funds risks a
     * resume that fails after the user's DASH is already irreversibly locked
     * (matching iOS, which excludes DashPay provisioning from the resume
     * path). A user who resumes and wants DashPay capability adds those keys
     * afterward via the Add Identity Key flow.
     *
     * Before this call relays a lock that has no finality proof (one still
     * built, or one recorded as broadcast after an attempt whose outcome was
     * unknown), Rust checks [keys] at the network's protocol version and the
     * lock's recorded amount against what they need. A lock holding less (a
     * lock built before an upgrade brought larger keys) is refused with
     * [DashSdkError.PlatformWallet.IdentityFundingBelowMinimum]. The refusal
     * means only that THIS call withheld a relay: the outpoint stays tracked,
     * Rust names it as held, and an earlier send of the same lock may still
     * confirm. A lock that already has its proof is never refused for its
     * amount.
     *
     * A lock pays the registration of the identity slot it was built for,
     * with the keys the wallet derives there. Rust refuses, before the lock
     * is relayed or anything is signed, an [identityIndex] other than
     * [lock]'s [TrackedAssetLock.registrationIndex]
     * ([DashSdkError.PlatformWallet.AssetLockRegistrationSlotMismatch], not
     * sent, the lock still tracked; a lock rebuilt after a restore, whose slot
     * is not known, takes any slot that has no identity and no unfinished
     * registration), and [keys] whose rows are not all the
     * keys the wallet derives at [identityIndex] for their key ids and types
     * ([DashSdkError.PlatformWallet.IdentityKeysNotDerivedAtSlot], the lock
     * held for a resume). For that check Rust reads the seed through
     * [coreSignerHandle]'s resolver once, before submitting. This wrapper
     * checks neither: the rule lives once, in Rust, for every host
     * (← Swift `ManagedPlatformWallet.resumeIdentityWithAssetLock`, which
     * gets the same refusals).
     */
    suspend fun resumeWithExistingAssetLock(
        walletHandle: Long,
        lock: TrackedAssetLock,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ByteArray = gate.opReturningCompletedResult {
        resumeRegistration(walletHandle, lock, identityIndex, keys, signerHandle, coreSignerHandle, null)
    }

    /**
     * [resumeWithExistingAssetLock] with the evidence of its waits beside the identity id:
     * the same call, refusing, failing and succeeding exactly as it does. Its evidence is one
     * identity create step, with what its wait established or one of three reasons:
     * [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted] where an earlier attempt had registered the identity with this
     * lock, so this call sent nothing, or one of the two later-read reasons
     * [registerWithWalletFundingWithWaitResult] names. Port of Swift's
     * `ManagedPlatformWallet.resumeIdentityWithAssetLockWithWaitResult`
     * (`consumeInvitationVoucher: false`). See [IdentityRegistration] for what a returned
     * result and a thrown error mean.
     */
    suspend fun resumeWithExistingAssetLockWithWaitResult(
        walletHandle: Long,
        lock: TrackedAssetLock,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): WalletWriteResult<ByteArray> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val identityId = resumeRegistration(walletHandle, lock, identityIndex, keys, signerHandle, coreSignerHandle, out)
        walletWriteResult(out, handbackFailure) { identityId }
    }

    private fun resumeRegistration(
        walletHandle: Long,
        lock: TrackedAssetLock,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray {
        require(lock.fundingType == TrackedAssetLock.FundingType.IDENTITY_REGISTRATION) {
            "registration recovery requires funding type 0, got ${lock.fundingType.raw}"
        }
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        val native = mapNativeErrors {
            resumeNative.call(
                walletHandle = walletHandle,
                outpointTxid = lock.outpointTxid,
                outpointVout = lock.outpointVout,
                identityIndex = identityIndex,
                pubkeysBlob = IdentityPubkeyCodec.encode(keys.rows),
                signerHandle = signerHandle,
                coreSignerHandle = coreSignerHandle,
                consumeInvitationVoucher = false,
                waitResultOut = waitResultOut,
            )
        }
        // The registration already went through: a result Kotlin cannot read
        // carries Rust's handback class. The standalone handle is only an FFI
        // result (the identity is already folded into Rust's manager and
        // Room), released here whatever the read does.
        return readingRegisteredIdentity(native.managedIdentityHandle) {
            check(native.managedIdentityHandle != 0L) {
                "native registration returned a null managed-identity handle"
            }
            check(native.identityId.size == 32) {
                "native registration returned ${native.identityId.size}-byte identity id"
            }
            native.identityId.copyOf()
        }
    }

    /**
     * Reclaim an unclaimed DIP-13 invitation voucher by registering a NEW
     * identity funded by it — the "register" reclaim target (the sibling
     * of `IdentityCredits.reclaimInvitationAsTopUp`). The voucher's DASH
     * was OP_RETURN-burned at create; the value returns as the new
     * identity's credits. ← Swift
     * `ManagedPlatformWallet.resumeIdentityWithAssetLock(consumeInvitationVoucher: true)`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift).
     *
     * Takes the raw outpoint (from the invitation row's `rawOutPoint`),
     * not a [TrackedAssetLock] — invitation locks are deliberately
     * excluded from the generic tracked-lock recovery model, and no
     * funding-type or registration-index gate applies: the identity slot
     * is the one the wallet picked for the new identity. [keys] carries the
     * rows of [provisionNewIdentity] with `withClassicalDashPayKeys = false`
     * at that slot, without the DashPay pair: a reclaim sends no contact
     * request, matching iOS.
     * `consumeInvitationVoucher = true` is the explicit authorization
     * Rust core requires; this is one of the two call sites that pass it.
     *
     * @return the 32-byte identity id of the newly-registered identity.
     */
    suspend fun reclaimInvitationAsNewIdentity(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ByteArray = gate.opReturningCompletedResult {
        reclaimAsNewIdentity(
            walletHandle, outPointTxid, outPointVout, identityIndex, keys, signerHandle, coreSignerHandle, null,
        )
    }

    /**
     * [reclaimInvitationAsNewIdentity] with the evidence of its waits beside the identity id:
     * the same call, refusing, failing and succeeding exactly as it does. Its evidence is one
     * identity create step, with what its wait established or one of three reasons:
     * [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted] where an earlier attempt had registered the identity with this
     * lock, so this call sent nothing, or one of the two later-read reasons
     * [registerWithWalletFundingWithWaitResult] names. Port of Swift's
     * `ManagedPlatformWallet.resumeIdentityWithAssetLockWithWaitResult`
     * (`consumeInvitationVoucher: true`). See [IdentityRegistration] for what a returned
     * result and a thrown error mean.
     */
    suspend fun reclaimInvitationAsNewIdentityWithWaitResult(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): WalletWriteResult<ByteArray> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val identityId = reclaimAsNewIdentity(
            walletHandle, outPointTxid, outPointVout, identityIndex, keys, signerHandle, coreSignerHandle, out,
        )
        walletWriteResult(out, handbackFailure) { identityId }
    }

    private fun reclaimAsNewIdentity(
        walletHandle: Long,
        outPointTxid: ByteArray,
        outPointVout: Int,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray {
        require(outPointTxid.size == 32) {
            "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
        }
        require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        require(keys.identityIndex == identityIndex) {
            "reclaim keys use identityIndex ${keys.identityIndex}, expected $identityIndex"
        }
        val native = mapNativeErrors {
            resumeNative.call(
                walletHandle = walletHandle,
                outpointTxid = outPointTxid,
                outpointVout = outPointVout,
                identityIndex = identityIndex,
                pubkeysBlob = IdentityPubkeyCodec.encode(keys.rows),
                signerHandle = signerHandle,
                coreSignerHandle = coreSignerHandle,
                consumeInvitationVoucher = true,
                waitResultOut = waitResultOut,
            )
        }
        // The registration already went through: a result Kotlin cannot read
        // carries Rust's handback class. The standalone handle is only an FFI
        // result (the identity is already folded into Rust's manager and
        // Room), released here whatever the read does.
        return readingRegisteredIdentity(native.managedIdentityHandle) {
            check(native.managedIdentityHandle != 0L) {
                "native reclaim returned a null managed-identity handle"
            }
            check(native.identityId.size == 32) {
                "native reclaim returned ${native.identityId.size}-byte identity id"
            }
            native.identityId.copyOf()
        }
    }

    /**
     * Claim a `dashpay://invite` link: register a NEW identity for the
     * invitee funded by the imported voucher (DIP-13). Blocking (the SDK
     * refetches the funding tx by txid, then waits for the Platform
     * response). Works with no pre-existing identity — the fresh-invitee
     * onboarding path. ← Swift `ManagedPlatformWallet.claimInvitation`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift).
     *
     * [keys] carries the full fresh-registration set at the slot the wallet
     * picked: the rows of [provisionNewIdentity] with
     * `withClassicalDashPayKeys = true`, the new identity's own keys with
     * their contract bounds and after them the classical DashPay
     * ENCRYPTION/DECRYPTION pair where the network takes it
     * ([NewIdentityKeySet.includesClassicalDashPayKeys]). From protocol
     * version 16 the own keys already include the two keys for key exchanges
     * and Rust refuses a claim carrying the pair. Unlike asset-lock resume, a
     * claim funds a brand-new transition, so the invitee gets its DashPay keys
     * from the start. Each row's private key must already be persisted. No core signer: the asset-lock's outer signature
     * uses the link's raw voucher key.
     *
     * The [uri] is a bearer credential (it embeds the one-time voucher
     * key) — this wrapper never logs it and callers must not either.
     *
     * Cancellation: a claim that completed after its caller was cancelled
     * still returns the new id ([opReturningCompletedResult][org.dashfoundation.dashsdk.wallet.opReturningCompletedResult]).
     * Handle the result before the next suspension point.
     *
     * @return the 32-byte identity id of the newly-registered invitee
     *   identity (already folded into Rust's manager and Room).
     */
    suspend fun claimInvitation(
        walletHandle: Long,
        uri: String,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        // Long for the same 2038 reason as Dashpay.createInvitation.
        nowUnix: Long = System.currentTimeMillis() / 1000L,
    ): ByteArray = gate.opReturningCompletedResult {
        claim(walletHandle, uri, identityIndex, keys, signerHandle, nowUnix, null)
    }

    /**
     * [claimInvitation] with the evidence of its wait beside the identity id: the same call,
     * refusing, failing and succeeding exactly as it does. The evidence form of Swift's
     * `ManagedPlatformWallet.claimInvitation`.
     *
     * A claim is one state transition, the identity create the voucher pays for, under
     * [WriteStep.IdentityCreate][org.dashfoundation.dashsdk.batch.WriteStep.IdentityCreate]. Where a
     * submission of this call created the identity, the step holds what the wait for it
     * established. Where the wallet adopted a claim that had landed already (Platform refused this
     * one because the voucher is spent, and a proved read found, at the invitation's id, an identity
     * carrying exactly the keys submitted), nothing was waited for, and the step carries the reason
     * instead:
     * [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted]
     * where this call's one submission was refused outright, and
     * [AbsentWait.EffectProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.EffectProvedByLaterRead]
     * where the refusal came after a submission of this call whose result is not known. Either read
     * shows that such an identity exists, and not which state transition created it, so the second
     * case may still be an earlier call's claim. This write gives no other absent reason.
     *
     * A returned result means the claim succeeded. A thrown error is the plain form's, and does not
     * by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [isRetryable][DashSdkError.isRetryable]) before claiming again. A
     * panic in the native call comes back as
     * [TransactionBroadcastUnconfirmed][DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]
     * (maybe sent, not retryable): read the invitation's claim status before claiming again, as the
     * identity it names is there once a claim went through.
     */
    suspend fun claimInvitationWithWaitResult(
        walletHandle: Long,
        uri: String,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        nowUnix: Long = System.currentTimeMillis() / 1000L,
    ): WalletWriteResult<ByteArray> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val identityId = claim(walletHandle, uri, identityIndex, keys, signerHandle, nowUnix, out)
        walletWriteResult(out, handbackFailure) { identityId }
    }

    @Suppress("LongParameterList")
    private fun claim(
        walletHandle: Long,
        uri: String,
        identityIndex: Int,
        keys: RegistrationKeySet,
        signerHandle: Long,
        nowUnix: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray {
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        require(keys.identityIndex == identityIndex) {
            "claim keys use identityIndex ${keys.identityIndex}, expected $identityIndex"
        }
        val native = mapNativeErrors {
            claimInvitationNative.call(
                walletHandle = walletHandle,
                uri = uri,
                identityIndex = identityIndex,
                pubkeysBlob = IdentityPubkeyCodec.encode(keys.rows),
                signerHandle = signerHandle,
                nowUnix = nowUnix,
                waitResultOut = waitResultOut,
            )
        }
        // The registration already went through: a result Kotlin cannot read
        // carries Rust's handback class. The standalone handle is only an FFI
        // result (the identity is already folded into Rust's manager and
        // Room), released here whatever the read does.
        return readingRegisteredIdentity(native.managedIdentityHandle) {
            check(native.managedIdentityHandle != 0L) {
                "native claim returned a null managed-identity handle"
            }
            check(native.identityId.size == 32) {
                "native claim returned ${native.identityId.size}-byte identity id"
            }
            native.identityId.copyOf()
        }
    }

    /**
     * [read] the output of a paid registration inside the handback guard
     * ([readingPaidOutput]), then release its managed-identity [handle]
     * whatever the read does. Inline and holding the raw handle, so nothing
     * is allocated between the paid call's return and the guard, and no
     * Kotlin owner can fail to be built while the handle is unowned.
     */
    private inline fun <T> readingRegisteredIdentity(handle: Long, read: () -> T): T =
        try {
            readingPaidOutput("the registered identity", handbackFailure, read)
        } finally {
            if (handle != 0L) destroyManagedIdentity.destroy(handle)
        }

    /**
     * Derive the identity-registration keys for a wallet slot (path +
     * public key + private scalar). Pure compute — no Platform RPCs. The
     * caller persists each row's private key to the Keystore before
     * registering; see `IdentityKeyPreview`.
     *
     * @param count number of consecutive slots to derive; < 0 uses the
     *   Rust gap-limit default.
     */
    suspend fun previewRegistrationKeys(
        walletHandle: Long,
        mnemonicResolverHandle: Long,
        startIndex: Int,
        count: Int = -1,
    ): List<IdentityKeyPreview> = gate.opWithCleanupOnCancellation(
        cleanup = { previews -> previews.forEach { it.privateKey.fill(0) } },
    ) {
        val blob = mapNativeErrors {
            IdentityNative.previewRegistrationKeys(
                walletHandle,
                mnemonicResolverHandle,
                startIndex,
                count,
            )
        }
        IdentityKeyPreview.decodeAll(blob)
    }

    /**
     * Provisions a new identity of the wallet: the slot it registers at and
     * the keys it registers there, with their private keys. Port of Swift's
     * `ManagedPlatformWallet.provisionNewIdentity(withClassicalDashPayKeys:)`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift),
     * which hands the private keys to the Keychain persister instead. One FFI
     * call (`IdentityNative.provisionNewIdentity`, over
     * `platform_wallet_provision_new_identity_with_private_keys`); the wallet
     * decides everything, reading its seed through [mnemonicResolverHandle]:
     *
     * - The slot ([NewIdentityKeySet.identityIndex]): the lowest identity
     *   index that no identity the wallet stores, no registration asset lock
     *   it tracks and has not consumed, and no other provisioning of this
     *   process takes, so a slot given back is taken again by the next call.
     *   Picked and held at once, so two calls never get the same slot. Before
     *   its keys are derived the slot is looked up on Platform the way
     *   identity discovery looks an index up (one proved lookup per MASTER
     *   key type), and a slot an identity is registered at is skipped. The
     *   hold is in memory: it ends when the registration, invitation claim or
     *   creation from the shielded pool at that slot fails with nothing sent,
     *   when this call fails, or when the caller gives the slot back with
     *   [releaseProvisionedIdentitySlot] because it registers nothing there.
     * - The keys: those [newIdentityKeys] returns at that slot, at the
     *   protocol version the network proves now, then, with
     *   [withClassicalDashPayKeys] where the network takes it (no key exchange
     *   contract, before protocol version 16), the classical DashPay pair at
     *   the next two key ids ([NewIdentityKeySet.includesClassicalDashPayKeys]).
     *   [NewIdentityKeySet.fundingMinimumCredits] covers every key. An
     *   invitation reclaim passes false: it sends no contact request.
     *
     * Blocks on the network, on [Dispatchers.IO]. The returned set owns the
     * private keys: the caller stores each one (under
     * [NewIdentityKey.publicKeyHex], where the signer finds it) and closes the
     * set, which zeroes them, then registers
     * [NewIdentityKeySet.registrationRows] unchanged at
     * [NewIdentityKeySet.identityIndex]. A caller cancelled before it
     * received the set never learns the slot: the set is zeroed and its slot
     * given back here. A caller that then registers nothing
     * there (the user cancelled, a check of its own refused the attempt, the
     * keys could not be stored) gives the slot back with
     * [releaseProvisionedIdentitySlot]. A host that registers a key set of
     * its own at a slot it chooses, and the resume from a tracked asset lock,
     * which registers at the lock's slot, use [newIdentityKeys] instead.
     *
     * Throws [DashSdkError] as [mapNativeErrors] maps the native code, the
     * codes of [newIdentityKeys] (the SDK's error when a slot lookup went
     * unanswered), plus [DashSdkError.PlatformWallet.Generic] (99) for a
     * wallet with no identity index left, and
     * [DashSdkError.SerializationError] for a blob that does not decode (the
     * slot then stays held until the process ends). Nothing is sent by this
     * call.
     */
    suspend fun provisionNewIdentity(
        walletHandle: Long,
        mnemonicResolverHandle: Long,
        withClassicalDashPayKeys: Boolean,
    ): NewIdentityKeySet = gate.opWithCleanupOnCancellation(
        cleanup = { keys -> discardUndelivered(walletHandle, keys) },
    ) {
        val blob = mapNativeErrors {
            provisionNewIdentityNative.call(walletHandle, mnemonicResolverHandle, withClassicalDashPayKeys)
        }
        NewIdentityKeySet.decodeProvisioned(blob)
    }

    /**
     * Zeroes [keys], provisioned for a caller cancelled before it received
     * them, and gives their slot back: the caller never learned the slot, so
     * nothing can register there. A release that fails leaves the slot held
     * until the process ends; it never replaces the cancellation.
     */
    private fun discardUndelivered(walletHandle: Long, keys: NewIdentityKeySet) {
        keys.close()
        try {
            releaseProvisionedIdentitySlotNative.call(walletHandle, keys.identityIndex)
        } catch (_: Exception) {
            // Held until the process ends: a gap, never a shared slot.
        }
    }

    /**
     * Gives back the slot [provisionNewIdentity] provisioned at
     * [identityIndex], for a caller that registers nothing there: the user
     * cancelled, or a check of its own refused the attempt before any
     * registration, invitation claim, reclaim or creation from the shielded
     * pool was asked for. Port of Swift's
     * `ManagedPlatformWallet.releaseProvisionedIdentitySlot(_:)`.
     * One FFI call (`IdentityNative.releaseProvisionedIdentitySlot`, over
     * `platform_wallet_release_provisioned_identity_slot`): only the wallet's
     * in-memory hold ends, so the next provisioning may take the slot again
     * and its identity fills the gap; the release alone fills nothing. Keys
     * stored for the slot may stay: the same keys are derived there again.
     *
     * Not to be called while a flow at the slot may run, nor after one
     * returned: that flow ends the hold itself when nothing was sent. Returns
     * whether a hold was ended. Throws [DashSdkError] as [mapNativeErrors]
     * maps the native code ([DashSdkError.PlatformWallet.NotFound] for a
     * wallet handle Rust does not know), and [IllegalArgumentException] for a
     * negative [identityIndex].
     */
    suspend fun releaseProvisionedIdentitySlot(walletHandle: Long, identityIndex: Int): Boolean = gate.op {
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        mapNativeErrors {
            releaseProvisionedIdentitySlotNative.call(walletHandle, identityIndex)
        }
    }

    /**
     * The keys a new identity at [identityIndex] registers, with their
     * private keys: port of the key half of Swift's
     * `ManagedPlatformWallet.prePersistIdentityKeysForRegistration(identityIndex:)`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift).
     * A new identity whose slot the wallet picks is provisioned with
     * [provisionNewIdentity]; this call is for a slot the caller already has
     * (the resume from a tracked asset lock at the lock's slot) or a key set
     * of its own.
     * One FFI call (`IdentityNative.newIdentityKeys`): Rust decides the keys
     * from the protocol version the network proves now (how many there are,
     * and each key's type, purpose, security level and derivation path; the
     * SDK's ML_DSA_65 keys where the network admits them, the classical
     * secp256k1 set before), reading the wallet's seed through
     * [mnemonicResolverHandle], and estimates the credits a lock funding
     * exactly these keys must hold ([NewIdentityKeySet.fundingMinimumCredits]).
     * Blocks on the network, on [Dispatchers.IO].
     *
     * The returned set owns the private keys: the caller stores each one
     * (under [NewIdentityKey.publicKeyHex], where the signer finds it) and
     * closes the set, which zeroes them. Its rows
     * ([NewIdentityKeySet.registrationRows]) are registered as they come,
     * contract bounds included. Where
     * [NewIdentityKeySet.takesClassicalDashPayKeys] is true, a caller may add
     * the classical DashPay pair after them at the next key ids
     * ([RegistrationKeys.dashPayFirstKeyId]); where it is false (protocol
     * version 16 on, where the keys include the two for key exchanges) Rust
     * refuses a registration carrying the pair
     * ([DashSdkError.PlatformWallet.NewIdentityClassicalDashPayKeys]).
     *
     * Throws [DashSdkError] as [mapNativeErrors] maps the native code:
     * [DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported] for a
     * network version this build has no tables for,
     * [DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion] for keys the
     * network admits that the SDK's pinned protocol version cannot build,
     * [DashSdkError.PlatformWallet.NotFound] for a wallet handle Rust does not
     * know or a wallet removed or re-created while its keys were derived,
     * [DashSdkError.PlatformWallet.WalletOperation] for a resolver failure,
     * [DashSdkError.PlatformWallet.Generic] when the network's version could
     * not be proved or the resolver gave another wallet's mnemonic (both 99)
     * or the resolver handle is null (3), and
     * [DashSdkError.SerializationError] for a blob that does not decode.
     * Nothing is sent by this call.
     */
    suspend fun newIdentityKeys(
        walletHandle: Long,
        mnemonicResolverHandle: Long,
        identityIndex: Int,
    ): NewIdentityKeySet = gate.opWithCleanupOnCancellation(
        cleanup = { keys -> keys.close() },
    ) {
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        val blob = mapNativeErrors {
            newIdentityKeysNative.call(walletHandle, mnemonicResolverHandle, identityIndex)
        }
        NewIdentityKeySet.decode(identityIndex, blob)
    }

    /**
     * The credits an asset lock funding a new identity of the wallet must
     * hold, for a screen to show before any key is derived. One FFI call
     * (`IdentityNative.newIdentityFundingMinimum`, over
     * `platform_wallet_new_identity_funding_minimum`): Rust estimates it at
     * the protocol version the network proves now, for the keys a new
     * identity registers there and, with [includeDashPayKeys], for the
     * DashPay pair the caller registers after them
     * ([RegistrationKeys.buildRegistrationRows]) where the network takes it
     * ([newIdentityTakesClassicalDashPayKeys]); where it does not, the flag
     * adds nothing. Needs no seed. Blocks on the network, on
     * [Dispatchers.IO].
     *
     * Rust's figure, unchanged: in credits (divide by 1,000, rounding up, for
     * duffs). Showing it decides nothing: the asset-lock registration
     * ([registerWithWalletFunding]) checks the amount it is given against
     * Rust's estimate for the keys it registers, and refuses a smaller one
     * with [DashSdkError.PlatformWallet.IdentityFundingBelowMinimum] before
     * any asset lock is built.
     *
     * Throws [DashSdkError] as [mapNativeErrors] maps the native code:
     * [DashSdkError.PlatformWallet.NotFound] for a wallet handle Rust does
     * not know, [DashSdkError.PlatformWallet.WalletOperation] for a call
     * inside a runtime,
     * [DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported] for a
     * network version this build has no tables for,
     * [DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion] for keys
     * the SDK's pinned protocol version cannot build, and the SDK's error
     * when the network's version could not be proved. Nothing is sent by
     * this call.
     */
    suspend fun newIdentityFundingMinimumCredits(
        walletHandle: Long,
        includeDashPayKeys: Boolean,
    ): Long = gate.op {
        mapNativeErrors {
            newIdentityFundingMinimumNative.call(walletHandle, includeDashPayKeys)
        }
    }

    /**
     * Whether a new identity of the wallet may register the classical
     * DashPay pair after its keys, at the protocol version the network proves
     * now, for a screen to show before any key is derived. One FFI call
     * (`IdentityNative.newIdentityTakesClassicalDashPayKeys`, over
     * `platform_wallet_new_identity_takes_classical_dashpay_keys`): Rust's
     * answer, true where the network has no key exchange contract, false
     * where it has (protocol version 16 on). Once the keys are derived, follow
     * [NewIdentityKeySet.takesClassicalDashPayKeys] instead, the answer for
     * the version they were derived at. Needs no seed. Blocks on the network,
     * on [Dispatchers.IO].
     *
     * Throws [DashSdkError] as [mapNativeErrors] maps the native code:
     * [DashSdkError.PlatformWallet.NotFound] for a wallet handle Rust does
     * not know, [DashSdkError.PlatformWallet.WalletOperation] for a call
     * inside a runtime,
     * [DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported] for a
     * network version this build has no tables for, and the SDK's error when
     * the network's version could not be proved. Nothing is sent by this
     * call.
     */
    suspend fun newIdentityTakesClassicalDashPayKeys(walletHandle: Long): Boolean = gate.op {
        mapNativeErrors {
            newIdentityTakesClassicalDashPayKeysNative.call(walletHandle)
        }
    }

    /**
     * Whether the identity [identityId] (32 bytes) of the wallet has yet to
     * add a key for key exchanges, for a screen to offer adding them. One FFI
     * call (`IdentityNative.identityNeedsKeyExchangeKeys`, over
     * `platform_wallet_identity_needs_key_exchange_keys`): Rust's answer,
     * true where the network has key exchanges (protocol version 16 on) and
     * the identity, as the network holds it, lacks an enabled key an exchange
     * can be written to or one that can sign an exchange. Reads no seed.
     * Blocks on the network, on [Dispatchers.IO].
     *
     * Throws [DashSdkError] as [mapNativeErrors] maps the native code:
     * [DashSdkError.NotFound] for an identity the wallet does not hold,
     * [DashSdkError.PlatformWallet.NotFound] for a wallet handle Rust does not
     * know, and the SDK's error when the network's version could not be
     * proved. Nothing is sent by this call.
     */
    suspend fun identityNeedsKeyExchangeKeys(walletHandle: Long, identityId: ByteArray): Boolean = gate.op {
        mapNativeErrors {
            identityNeedsKeyExchangeKeysNative.call(walletHandle, identityId)
        }
    }

    /**
     * The keys the identity [identityId] (32 bytes) of the wallet lacks for
     * key exchanges, with their private keys, for the caller to store and add
     * with one identity update. One FFI call (`IdentityNative.keyExchangeKeys`,
     * over `platform_wallet_key_exchange_keys_with_private_keys`): Rust decides
     * whether a key is needed, which, at which key ids and with which bounds
     * ([KeyExchangeKeySet]), reading the wallet's seed through
     * [mnemonicResolverHandle] only when a key is needed. Blocks on the
     * network, on [Dispatchers.IO].
     *
     * The returned set owns the private keys: the caller stores each one
     * (under [NewIdentityKey.publicKeyHex], where the signer finds it) before
     * the update is signed, and closes the set, which zeroes them. An empty
     * set means the identity needs no key. An update that adds a key the
     * identity holds by then (another device added it) is refused before
     * signing with [DashSdkError.PlatformWallet.IdentityUpdateKeysAlreadyHeld]:
     * ask for the keys again.
     *
     * Throws [DashSdkError] as [mapNativeErrors] maps the native code:
     * [DashSdkError.NotFound] for an identity the wallet does not hold,
     * [DashSdkError.PlatformWallet.NotFound] for a wallet handle Rust does not
     * know, [DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion] for an
     * SDK pinned below the version that brought a key type,
     * [DashSdkError.PlatformWallet.WalletOperation] for a resolver failure,
     * and [DashSdkError.SerializationError] for a blob that does not decode.
     * Nothing is sent by this call.
     */
    suspend fun keyExchangeKeys(
        walletHandle: Long,
        mnemonicResolverHandle: Long,
        identityId: ByteArray,
    ): KeyExchangeKeySet = gate.opWithCleanupOnCancellation(
        cleanup = { keys -> keys.close() },
    ) {
        val blob = mapNativeErrors {
            keyExchangeKeysNative.call(walletHandle, mnemonicResolverHandle, identityId)
        }
        KeyExchangeKeySet.decode(blob)
    }

    /**
     * Whether the identity [identityId] (32 bytes) of the wallet has yet to
     * add a classical DashPay key, for a screen to offer adding them. One FFI
     * call (`IdentityNative.identityNeedsClassicalDashPayKeys`, over
     * `platform_wallet_identity_needs_classical_dashpay_keys`): Rust's answer,
     * true where the identity, as the network holds it, lacks an enabled
     * secp256k1 key to send a `contactRequest` or a `privateContactRequest`
     * with, or one to receive it with. An identity created at protocol version
     * 16 lacks both. Reads no seed. Blocks on the network, on
     * [Dispatchers.IO]. Throws as [identityNeedsKeyExchangeKeys] does. Nothing
     * is sent by this call.
     */
    suspend fun identityNeedsClassicalDashPayKeys(walletHandle: Long, identityId: ByteArray): Boolean = gate.op {
        mapNativeErrors {
            identityNeedsClassicalDashPayKeysNative.call(walletHandle, identityId)
        }
    }

    /**
     * The classical DashPay keys the identity [identityId] (32 bytes) of the
     * wallet lacks, with their private keys, for the caller to store and add
     * with one identity update, as with [keyExchangeKeys]. One FFI call
     * (`IdentityNative.classicalDashPayKeys`, over
     * `platform_wallet_classical_dashpay_keys_with_private_keys`). The returned
     * set owns the private keys and is empty where the identity needs no key.
     *
     * An identity that also lacks its keys for key exchanges is given the SAME
     * key ids by this call and by [keyExchangeKeys] until one update has
     * landed: add one kind, then ask for the other.
     *
     * Throws as [keyExchangeKeys] does, and
     * [DashSdkError.PlatformWallet.Generic] with native code 119
     * (`ErrorIdentityKeysUpdateRefused`) where Platform, at the protocol
     * version the network runs, would refuse the keys in an identity update.
     * Nothing is sent by this call.
     */
    suspend fun classicalDashPayKeys(
        walletHandle: Long,
        mnemonicResolverHandle: Long,
        identityId: ByteArray,
    ): ClassicalDashPayKeySet = gate.opWithCleanupOnCancellation(
        cleanup = { keys -> keys.close() },
    ) {
        val blob = mapNativeErrors {
            classicalDashPayKeysNative.call(walletHandle, mnemonicResolverHandle, identityId)
        }
        ClassicalDashPayKeySet.decode(blob)
    }

    /**
     * Derive the ECDSA secp256k1 keypairs at key ids 0..[count] of the fixed
     * [identityIndex] (path + public key + private scalar). Pure compute, no
     * Platform RPCs. Not the keys a new identity registers: those come from
     * [newIdentityKeys], which Rust decides for the network's protocol
     * version. The caller zeroes each row's private key.
     *
     * @param count number of keys to derive; < 0 derives as many as the
     *   wallet's classical key set holds. ([previewRegistrationKeys], by
     *   contrast, walks the *identity* index at the MASTER slot for the
     *   discovery preview.)
     */
    suspend fun previewRegistrationKeySet(
        walletHandle: Long,
        mnemonicResolverHandle: Long,
        identityIndex: Int,
        count: Int = -1,
    ): List<IdentityKeyPreview> = gate.opWithCleanupOnCancellation(
        cleanup = { previews -> previews.forEach { it.privateKey.fill(0) } },
    ) {
        val blob = mapNativeErrors {
            IdentityNative.previewRegistrationKeySet(
                walletHandle,
                mnemonicResolverHandle,
                identityIndex,
                count,
            )
        }
        IdentityKeyPreview.decodeAll(blob)
    }

    /**
     * Register a new identity funded from the wallet's Core balance. The
     * single entry point the registration coordinator's body calls. [keys] are
     * the rich registration rows (from [provisionNewIdentity], at the slot it
     * picked; or the new identity's own keys from [newIdentityKeys], then any
     * rows [RegistrationKeys.buildRegistrationRows] adds); each row's private
     * half must already be persisted.
     * [coreSignerHandle] signs the asset lock, and once Platform accepted the
     * identity Rust reads the seed through it once more to check the new keys
     * at their slots for their derivation breadcrumbs.
     *
     * Rust checks [amountDuffs] against its estimate for [keys] at the
     * network's protocol version before any asset lock is built, and refuses
     * a smaller amount with
     * [DashSdkError.PlatformWallet.IdentityFundingBelowMinimum] (not sent,
     * not retryable as it is), which carries the minimum.
     * [newIdentityFundingMinimumCredits] gives the figure ahead of time.
     *
     * Refused with
     * [UnfinishedAssetLocks][DashSdkError.PlatformWallet.UnfinishedAssetLocks]
     * while any registration lock of the wallet is unfinished, whatever its
     * slot: nothing was sent and [identityIndex] is free again. That error says
     * how the user goes on.
     *
     * @return the 32-byte identity id.
     */
    suspend fun registerWithWalletFunding(
        walletHandle: Long,
        amountDuffs: Long,
        accountIndex: Int,
        identityIndex: Int,
        keys: List<IdentityPubkey>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): ByteArray = gate.opReturningCompletedResult {
        registerFunded(walletHandle, amountDuffs, accountIndex, identityIndex, keys, signerHandle, coreSignerHandle, null)
    }

    /**
     * [registerWithWalletFunding] with the evidence of its waits beside the identity id: the
     * same call, refusing, failing and succeeding exactly as it does.
     *
     * The identity comes with what the wait for the identity create established
     * ([WriteStep.IdentityCreate][org.dashfoundation.dashsdk.batch.WriteStep.IdentityCreate]), or with the reason there is none:
     * - [AbsentWait.ProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.ProvedByLaterRead]: this call's wait returned no verified result, and a proved block made afterwards
     *   holds this call's own registration, with result code 0;
     * - [AbsentWait.EffectProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.EffectProvedByLaterRead]: this call's wait returned no verified result, and proved reads found only its
     *   effect, an identity at the lock's id that holds a key this call signed, which another
     *   registration the same lock paid for would leave as well.
     *
     * This write pays for a new lock, which no earlier attempt can have registered with, so it gives
     * no other absent reason: taking over an earlier attempt's identity
     * ([AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted]) happens only when a lock is
     * resumed ([resumeWithExistingAssetLockWithWaitResult], [reclaimInvitationAsNewIdentityWithWaitResult]).
     *
     * Port of Swift's `ManagedPlatformWallet.registerIdentityWithFundingWithWaitResult`. See
     * [IdentityRegistration] for what a returned result and a thrown error mean.
     */
    suspend fun registerWithWalletFundingWithWaitResult(
        walletHandle: Long,
        amountDuffs: Long,
        accountIndex: Int,
        identityIndex: Int,
        keys: List<IdentityPubkey>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): WalletWriteResult<ByteArray> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val identityId =
            registerFunded(walletHandle, amountDuffs, accountIndex, identityIndex, keys, signerHandle, coreSignerHandle, out)
        walletWriteResult(out, handbackFailure) { identityId }
    }

    private fun registerFunded(
        walletHandle: Long,
        amountDuffs: Long,
        accountIndex: Int,
        identityIndex: Int,
        keys: List<IdentityPubkey>,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray {
        require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        return mapNativeErrors {
            registerWithFundingNative.call(
                walletHandle,
                amountDuffs,
                accountIndex,
                identityIndex,
                IdentityPubkeyCodec.encode(keys),
                signerHandle,
                coreSignerHandle,
                waitResultOut,
            )
        }
    }

    /**
     * Register a new identity funded by the wallet's already-committed
     * Platform-payment (DIP-17) address balances — the ID-08 path, distinct
     * from [registerWithWalletFunding] (ID-01) which builds a new Core asset
     * lock. Keys must already be derived + persisted (see
     * [provisionNewIdentity]); [inputs] are the funding addresses (the
     * greedily-packed balance-carrying Platform-payment addresses). [keys] are
     * the rich registration rows (from [provisionNewIdentity], or the new
     * identity's own keys, then any rows
     * [RegistrationKeys.buildRegistrationRows] adds). The same [signerHandle] drives
     * both the identity-key and platform-address signing roles. Nonces are
     * auto-fetched Rust-side.
     *
     * Cancellation: as for [registerFromAddressesAuto].
     *
     * @return the 32-byte identity id.
     */
    suspend fun registerFromAddresses(
        walletHandle: Long,
        identityIndex: Int,
        keys: List<IdentityPubkey>,
        signerHandle: Long,
        inputs: List<FundingInput>,
    ): ByteArray = gate.opReturningCompletedResult {
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        require(inputs.isNotEmpty()) { "inputs must not be empty" }
        mapNativeErrors {
            registerFromAddressesNative.call(
                walletHandle,
                identityIndex,
                IdentityPubkeyCodec.encode(keys),
                signerHandle,
                FundingInput.encode(inputs),
            )
        }
    }

    /**
     * [registerFromAddresses] with Rust choosing the input addresses. One
     * FFI call (`IdentityNative.registerIdentityFromAddressesAuto`, over
     * `platform_wallet_register_identity_with_signer_auto`): Rust picks the
     * inputs among the platform addresses of [accountIndex], reading their
     * balances from Platform, so the new identity is created holding
     * [amountCredits] and the first input, the one that pays the fee, keeps
     * at least the fee Rust estimates for [keys]. No change output; nonces
     * are fetched Rust-side. ← Swift
     * `ManagedPlatformWallet.registerIdentityFromAddresses(accountIndex:amountCredits:...)`.
     *
     * Keys must already be derived and persisted (see [provisionNewIdentity]).
     * [keys] are the rich registration rows (from [provisionNewIdentity], or
     * the new identity's own keys, then any rows
     * [RegistrationKeys.buildRegistrationRows] adds). The same
     * [signerHandle] drives both the identity-key and platform-address
     * signing roles.
     *
     * A selection Rust cannot make (no address of the account can be an
     * input, none covers [amountCredits] with the fee left on the first
     * input, it needs more inputs than one transition takes, or no choice of
     * addresses makes a registration within the size a transition may have)
     * is refused as not sent before anything is signed.
     *
     * The registration moves credits, so a caller cancelled after the native
     * call completed still receives the identity id instead of a
     * cancellation ([opReturningCompletedResult]): it must not register
     * again with fresh inputs. The caller handles the id before it suspends
     * again.
     *
     * @return the 32-byte identity id.
     */
    suspend fun registerFromAddressesAuto(
        walletHandle: Long,
        identityIndex: Int,
        keys: List<IdentityPubkey>,
        signerHandle: Long,
        accountIndex: Int,
        amountCredits: Long,
    ): ByteArray = gate.opReturningCompletedResult {
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        require(amountCredits > 0) { "amountCredits must be positive, got $amountCredits" }
        mapNativeErrors {
            registerFromAddressesAutoNative.call(
                walletHandle,
                identityIndex,
                IdentityPubkeyCodec.encode(keys),
                signerHandle,
                accountIndex,
                amountCredits,
            )
        }
    }

    /**
     * [registerFromAddressesAuto] with Rust choosing the inputs among the
     * wallet's post-quantum (P2PQKH) addresses of [accountIndex] as well as
     * its P2PKH ones. Port of Swift's
     * `registerIdentityFromAccountAddresses(accountIndex:amountCredits:identityIndex:identityPubkeys:signer:storage:)`.
     *
     * The manager's own signer signs for the identity keys and the P2PKH
     * addresses. The P2PQKH ones are signed for in Rust, which reads the
     * mnemonic through the manager's resolver only when one of them may be
     * spent from. Below protocol version 16, which has no P2PQKH addresses, it is not read and this is
     * [registerFromAddressesAuto].
     *
     * The keys, the refusals before anything is signed and what a cancelled
     * caller receives are as there. Read `p2pqkhAddresses()` on the wallet for
     * the new balances of the P2PQKH addresses.
     *
     * @return the 32-byte identity id.
     */
    suspend fun registerFromAccountAddresses(
        walletHandle: Long,
        identityIndex: Int,
        keys: List<IdentityPubkey>,
        accountIndex: Int,
        amountCredits: Long,
    ): ByteArray = gate.opReturningCompletedResult {
        registerFromAccount(walletHandle, identityIndex, keys, accountIndex, amountCredits, null)
    }

    /**
     * [registerFromAccountAddresses] with the evidence of its waits beside the identity id:
     * the same call, refusing, failing and succeeding exactly as it does, and returned to a
     * cancelled caller as it is. Port of Swift's
     * `registerIdentityFromAccountAddressesWithWaitResult` (`ManagedPlatformWalletAccountAddressRegistration.swift`).
     * See [IdentityRegistration] for what a returned result and a thrown error mean.
     */
    suspend fun registerFromAccountAddressesWithWaitResult(
        walletHandle: Long,
        identityIndex: Int,
        keys: List<IdentityPubkey>,
        accountIndex: Int,
        amountCredits: Long,
    ): WalletWriteResult<ByteArray> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val identityId = registerFromAccount(walletHandle, identityIndex, keys, accountIndex, amountCredits, out)
        walletWriteResult(out, handbackFailure) { identityId }
    }

    private fun registerFromAccount(
        walletHandle: Long,
        identityIndex: Int,
        keys: List<IdentityPubkey>,
        accountIndex: Int,
        amountCredits: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray = mapNativeErrors {
        registerFromAccountAddressesNative.call(
            walletHandle,
            identityIndex,
            IdentityPubkeyCodec.encode(keys),
            checkNotNull(managerSignerHandle) { "this IdentityRegistration has no manager signer" }(),
            checkNotNull(managerMnemonicResolverHandle) { "this IdentityRegistration has no manager resolver" }(),
            accountIndex,
            amountCredits,
            waitResultOut,
        )
    }

    /**
     * Scan the wallet for registered identities (gap-limit walk). Returns
     * the discovered 32-byte identity ids.
     *
     * @param startIndex first slot to probe; < 0 uses the Rust default.
     */
    suspend fun discoverIdentities(
        walletHandle: Long,
        mnemonicResolverHandle: Long,
        startIndex: Int = -1,
        gapLimit: Int = 5,
    ): List<ByteArray> = gate.op {
        val flat = mapNativeErrors {
            IdentityNative.discoverIdentities(
                walletHandle,
                mnemonicResolverHandle,
                startIndex,
                gapLimit,
            )
        }
        flat.asList().chunked(32) { it.toByteArray() }.filter { it.size == 32 }
    }

    /**
     * Register a DPNS name for [identityId] (32 bytes), signed via
     * [signerHandle]. Returns the full domain name (e.g. `"alice.dash"`).
     *
     * @param maxContestFund the most, in credits, the identity pays into
     *   the contest a contested name joins, and the identity must hold it;
     *   `null` states the current fund to join, read just before signing. A name that joins no contest
     *   ignores it. Mirrors Swift `ManagedPlatformWallet.registerDpnsName`.
     *
     * A registration that completes after its caller was cancelled still returns the name
     * to the immediate caller
     * ([opReturningCompletedResult][org.dashfoundation.dashsdk.wallet.opReturningCompletedResult]).
     */
    suspend fun registerDpnsName(
        walletHandle: Long,
        identityId: ByteArray,
        label: String,
        signerHandle: Long,
        maxContestFund: Long? = null,
    ): String = gate.opReturningCompletedResult {
        sendRegisterDpnsName(walletHandle, identityId, label, signerHandle, maxContestFund, null)
    }

    /**
     * [registerDpnsName] with the evidence of its waits beside the full domain name: the same
     * call, refusing, failing and succeeding exactly as it does. Port of Swift's
     * `ManagedPlatformWallet.registerDpnsNameWithWaitResult`.
     *
     * A registration sends up to three state transitions, and its evidence lists them in the
     * order they were sent:
     * 1. [WriteStep.DpnsExpiringPreorderDelete][org.dashfoundation.dashsdk.batch.WriteStep.DpnsExpiringPreorderDelete],
     *    only when a pending preorder about to expire was deleted first;
     * 2. [WriteStep.DpnsPreorder][org.dashfoundation.dashsdk.batch.WriteStep.DpnsPreorder];
     * 3. [WriteStep.DpnsDomain][org.dashfoundation.dashsdk.batch.WriteStep.DpnsDomain].
     *
     * The preorder step is absent with
     * [AbsentWait.EarlierResultAdopted][org.dashfoundation.dashsdk.batch.AbsentWait.EarlierResultAdopted]
     * when a pending preorder an earlier registration left was revealed again: this call sent no
     * preorder and waited for none. Every other step holds what its wait established, and no
     * step gives another absent reason. Look a step up by its name
     * ([WalletWriteEvidence.waitEvidenceFor][org.dashfoundation.dashsdk.batch.WalletWriteEvidence.waitEvidenceFor]),
     * never by its position: the delete is there only when one was sent.
     *
     * A returned result means the name was registered. A thrown error is the plain form's, and
     * does not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery], [DashSdkError.isRetryable]) and resolve the wallet's pending
     * operation ([pendingOperations][org.dashfoundation.dashsdk.wallet.pendingOperations])
     * before registering again. A panic in the native call is such an error, classed as
     * possibly sent. An evidence with no steps means this call holds no result of a wait; it
     * never means that nothing was sent.
     */
    suspend fun registerDpnsNameWithWaitResult(
        walletHandle: Long,
        identityId: ByteArray,
        label: String,
        signerHandle: Long,
        maxContestFund: Long? = null,
    ): WalletWriteResult<String> = gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendRegisterDpnsName(walletHandle, identityId, label, signerHandle, maxContestFund, out)
        }
    }

    /** The body [registerDpnsName] and its twin share. */
    private fun sendRegisterDpnsName(
        walletHandle: Long,
        identityId: ByteArray,
        label: String,
        signerHandle: Long,
        maxContestFund: Long?,
        waitResultOut: Array<String?>?,
    ): String {
        require(maxContestFund == null || maxContestFund >= 0) {
            "maxContestFund must be non-negative, got $maxContestFund"
        }
        return mapNativeErrors {
            registerDpnsNameNative.call(walletHandle, identityId, label, maxContestFund ?: 0L, signerHandle, waitResultOut)
        }
    }
}

