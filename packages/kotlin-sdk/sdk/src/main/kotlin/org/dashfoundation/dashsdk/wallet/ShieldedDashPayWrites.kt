package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.DashpayNative
import org.dashfoundation.dashsdk.ffi.KeyExchangesNative
import org.dashfoundation.dashsdk.ffi.PrivateDocumentCreateNative
import org.dashfoundation.dashsdk.security.WalletStorageWrappingKeys
import org.dashfoundation.dashsdk.tokens.AcceptedContactRequest
import org.dashfoundation.dashsdk.tokens.ContactRequestIntent
import org.dashfoundation.dashsdk.tokens.ContactRequestRef
import org.dashfoundation.dashsdk.tokens.ContactRequestResult
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice

// The bodies the DashPay writes paid from the shielded pool share with their `...WithWaitResult`
// twin: the private contact request send and its private accept, the contact request through a
// key exchange (sent, sent from a contact code, and the accept), and the private document entry.
// Each is the plain form's call; the plain form passes no evidence slot, its twin one. They run
// inside the teardown gate their caller opens, so the checks, the native call and the reading of
// the result keep the order they had: a manager's handles are read after the arguments were
// checked. The bodies of the three writes through a key exchange are in
// `PlatformWalletManagerKeyExchangeContactRequests.kt`, beside the checks they share.

/**
 * The JNI calls of the DashPay writes paid from the shielded pool, and the secret store a write
 * through a key exchange opens around its payment: one seam so unit tests can stand in for the
 * native library, which JVM tests never load. Production uses [Jni]. Each write returns what its
 * plain form returns and takes `waitResultOut`, null for no evidence or a one-element array that
 * receives the text on success (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface ShieldedDashPayWritesNative {
    fun sendPrivateContactRequest(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray, intent: Int, leaveOutShieldedAddress: Boolean, accountLabel: String?,
        autoAcceptProof: ByteArray?, signerHandle: Long, waitResultOut: Array<String?>?,
    ): LongArray?

    fun acceptPrivateContactRequest(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, requestHandle: Long,
        leaveOutShieldedAddress: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
    ): LongArray?

    fun sendKeyExchangeContactRequest(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
        senderIdentityId: ByteArray, recipientIdentityId: ByteArray, intent: Int, accountLabel: String?,
        waitResultOut: Array<String?>?,
    ): LongArray?

    fun sendKeyExchangeContactRequestFromCode(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
        senderIdentityId: ByteArray, recipientIdentityId: ByteArray, code: String, waitResultOut: Array<String?>?,
    ): LongArray?

    fun acceptContactRequestThroughKeyExchange(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
        requestHandle: Long, waitResultOut: Array<String?>?,
    ): Long

    fun createPrivateDocumentEntry(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
        documentTypeName: String, senderIdentityId: ByteArray, recipientIdentityId: ByteArray, recipientKeyId: Long,
        authMode: Int, propertiesJson: String, waitResultOut: Array<String?>?,
    ): ByteArray?

    /** [KeyExchangesNative.createSecretStore]: the store a payment through a key exchange reads its keys from. */
    fun createSecretStore(keys: WalletStorageWrappingKeys): Long

    /** [KeyExchangesNative.destroySecretStore]. */
    fun destroySecretStore(handle: Long)

    /** [Sdk.hasShielded]: whether the native library has these writes' exports at all. */
    fun hasShielded(): Boolean

    /** [DashpayNative]'s, [KeyExchangesNative]'s and [PrivateDocumentCreateNative]'s exports. */
    object Jni : ShieldedDashPayWritesNative {
        override fun sendPrivateContactRequest(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, senderIdentityId: ByteArray,
            recipientIdentityId: ByteArray, intent: Int, leaveOutShieldedAddress: Boolean, accountLabel: String?,
            autoAcceptProof: ByteArray?, signerHandle: Long, waitResultOut: Array<String?>?,
        ): LongArray? = DashpayNative.sendPrivateContactRequestV2(
            managerHandle, walletId, resolverHandle, account, senderIdentityId, recipientIdentityId, intent,
            leaveOutShieldedAddress, accountLabel, autoAcceptProof, signerHandle, waitResultOut,
        )

        override fun acceptPrivateContactRequest(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, requestHandle: Long,
            leaveOutShieldedAddress: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
        ): LongArray? = DashpayNative.acceptPrivateContactRequestV2(
            managerHandle, walletId, resolverHandle, account, requestHandle, leaveOutShieldedAddress, signerHandle,
            waitResultOut,
        )

        override fun sendKeyExchangeContactRequest(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
            senderIdentityId: ByteArray, recipientIdentityId: ByteArray, intent: Int, accountLabel: String?,
            waitResultOut: Array<String?>?,
        ): LongArray? = KeyExchangesNative.sendContactRequestV2(
            managerHandle, walletId, resolverHandle, secretStoreHandle, account, senderIdentityId, recipientIdentityId,
            intent, accountLabel, waitResultOut,
        )

        override fun sendKeyExchangeContactRequestFromCode(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
            senderIdentityId: ByteArray, recipientIdentityId: ByteArray, code: String, waitResultOut: Array<String?>?,
        ): LongArray? = KeyExchangesNative.sendContactRequestFromCodeV2(
            managerHandle, walletId, resolverHandle, secretStoreHandle, account, senderIdentityId, recipientIdentityId,
            code, waitResultOut,
        )

        override fun acceptContactRequestThroughKeyExchange(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, secretStoreHandle: Long, account: Int,
            requestHandle: Long, waitResultOut: Array<String?>?,
        ): Long = KeyExchangesNative.acceptContactRequestV2(
            managerHandle, walletId, resolverHandle, secretStoreHandle, account, requestHandle, waitResultOut,
        )

        override fun createPrivateDocumentEntry(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
            documentTypeName: String, senderIdentityId: ByteArray, recipientIdentityId: ByteArray,
            recipientKeyId: Long, authMode: Int, propertiesJson: String, waitResultOut: Array<String?>?,
        ): ByteArray? = PrivateDocumentCreateNative.createEntryV2(
            managerHandle, walletId, resolverHandle, account, contractId, documentTypeName, senderIdentityId,
            recipientIdentityId, recipientKeyId, authMode, propertiesJson, waitResultOut,
        )

        override fun createSecretStore(keys: WalletStorageWrappingKeys): Long = KeyExchangesNative.createSecretStore(keys)

        override fun destroySecretStore(handle: Long) = KeyExchangesNative.destroySecretStore(handle)

        override fun hasShielded(): Boolean = Sdk.hasShielded()
    }
}

/**
 * The body of `PlatformWalletManager.sendPrivateContactRequest` and its twin: the request the
 * contact has, read as soon as the call returns. A library without shielded support is refused
 * first; [resolverHandle] and [signerHandle] are read after the argument check.
 */
@Suppress("LongParameterList")
internal fun privateContactRequestSend(
    managerHandle: Long,
    resolverHandle: () -> Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    senderIdentityId: ByteArray,
    recipientIdentityId: ByteArray,
    intent: ContactRequestIntent,
    accountLabel: String?,
    autoAcceptProof: ByteArray?,
    account: Int,
    shieldedAddress: ShieldedAddressChoice,
    waitResultOut: Array<String?>?,
    native: ShieldedDashPayWritesNative,
): ContactRequestResult {
    requireShieldedLibrary(PRIVATE_CONTACT_REQUEST_NEEDS_SHIELDED, native::hasShielded)
    require(account >= 0) { "account must be non-negative, got $account" }
    val sent = mapNativeErrors {
        native.sendPrivateContactRequest(
            managerHandle, walletId, resolverHandle(), account, senderIdentityId, recipientIdentityId,
            intent.ffiValue, shieldedAddress.leavesOut, accountLabel, autoAcceptProof, signerHandle(), waitResultOut,
        )
    }
    return ContactRequestResult.of(sent)
}

/**
 * The body of `PlatformWalletManager.acceptPrivateContactRequest` and its twin: the established
 * contact, read as soon as the call returns. A library without shielded support is refused first;
 * [resolverHandle] and [signerHandle] are read after the argument check.
 */
@Suppress("LongParameterList")
internal fun privateContactRequestAccept(
    managerHandle: Long,
    resolverHandle: () -> Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    request: ContactRequestRef,
    account: Int,
    shieldedAddress: ShieldedAddressChoice,
    waitResultOut: Array<String?>?,
    native: ShieldedDashPayWritesNative,
): AcceptedContactRequest {
    requireShieldedLibrary(PRIVATE_CONTACT_REQUEST_NEEDS_SHIELDED, native::hasShielded)
    require(account >= 0) { "account must be non-negative, got $account" }
    val accepted = mapNativeErrors {
        native.acceptPrivateContactRequest(
            managerHandle, walletId, resolverHandle(), account, request.value, shieldedAddress.leavesOut,
            signerHandle(), waitResultOut,
        )
    }
    return AcceptedContactRequest.of(accepted)
}

/**
 * The body of `PlatformWalletManager.createPrivateDocumentEntry` and its twin: the created entry,
 * read as soon as the call returns. A library without shielded support is refused first;
 * [resolverHandle] is read after the argument checks.
 */
@Suppress("LongParameterList")
internal fun privateDocumentEntryCreate(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    account: Int,
    contractId: ByteArray,
    documentTypeName: String,
    senderIdentityId: ByteArray,
    recipientIdentityId: ByteArray,
    recipientKeyId: Long,
    auth: PrivateDocumentSenderAuth,
    propertiesJson: String,
    waitResultOut: Array<String?>?,
    native: ShieldedDashPayWritesNative,
): PrivateDocumentEntryCreated {
    requireShieldedLibrary("a private document entry cannot be created", native::hasShielded)
    require(account >= 0) { "account must be non-negative, got $account" }
    for ((name, id) in listOf(
        "walletId" to walletId,
        "contractId" to contractId,
        "senderIdentityId" to senderIdentityId,
        "recipientIdentityId" to recipientIdentityId,
    )) {
        require(id.size == 32) { "$name must be exactly 32 bytes, got ${id.size}" }
    }
    val created = mapNativeErrors {
        native.createPrivateDocumentEntry(
            managerHandle, walletId, resolverHandle(), account, contractId, documentTypeName, senderIdentityId,
            recipientIdentityId, recipientKeyId, auth.ffiValue, propertiesJson, waitResultOut,
        )
    }
    // The entry was already created: a result Kotlin cannot read carries Rust's handback class.
    return readingPaidOutput("the created private document entry") {
        PrivateDocumentEntryCreated.fromBytes(created)
    }
}

/** What a private contact request write cannot do on a library without shielded support. */
private const val PRIVATE_CONTACT_REQUEST_NEEDS_SHIELDED = "a private contact request cannot be paid for"
