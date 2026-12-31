package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.ffi.DashpayNative
import org.dashfoundation.dashsdk.ffi.TokensNative

/**
 * The JNI calls of the DashPay writes that publish a document, the ones [Dashpay] makes with and
 * without the evidence of their waits: the public contact request sends (by id and from a
 * contact code), the public accept, the contact info write and the profile write, and the
 * handles the accept of an incoming request looks up and releases around its accept. One seam so
 * unit tests can stand in for the native library, which JVM tests never load. Production uses
 * [Jni]. Each write returns what its plain form returns and takes `waitResultOut`, null for no
 * evidence or a one-element array that receives the text on success
 * (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface DashpayWritesNative {
    fun sendContactRequest(
        walletHandle: Long, senderIdentityId: ByteArray, recipientIdentityId: ByteArray, intent: Int,
        leaveOutShieldedAddress: Boolean, accountLabel: String?, autoAcceptProof: ByteArray?,
        signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
    ): LongArray?

    fun sendContactRequestFromQr(
        walletHandle: Long, senderIdentityId: ByteArray, uri: String, intent: Int,
        leaveOutShieldedAddress: Boolean, signerHandle: Long, coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): LongArray?

    fun acceptContactRequest(
        walletHandle: Long, requestHandle: Long, leaveOutShieldedAddress: Boolean, signerHandle: Long,
        coreSignerHandle: Long, waitResultOut: Array<String?>?,
    ): LongArray?

    fun setContactInfo(
        walletHandle: Long, identityId: ByteArray, contactId: ByteArray, alias: String?, note: String?,
        displayHidden: Boolean, signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
    ): Int

    fun createOrUpdateProfile(
        walletHandle: Long, identityId: ByteArray, displayName: String?, publicMessage: String?,
        avatarUrl: String?, avatarBytes: ByteArray?, coreAddressAction: Int, coreAddressBytes: ByteArray?,
        platformAddressAction: Int, platformAddressBytes: ByteArray?, shieldedAddressAction: Int,
        shieldedAddressBytes: ByteArray?, doCreate: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String?

    /** [TokensNative.getManagedIdentity]: a snapshot handle, or NotFound for an identity the wallet does not manage. */
    fun managedIdentity(walletHandle: Long, identityId: ByteArray): Long

    /** [TokensNative.getIncomingContactRequest]: the request's handle, or 0 when it is not in local state. */
    fun incomingContactRequest(identityHandle: Long, senderId: ByteArray): Long

    /** [TokensNative.contactRequestDestroy]. Safe on 0. */
    fun contactRequestDestroy(handle: Long)

    /** [TokensNative.managedIdentityDestroy]. Safe on 0. */
    fun managedIdentityDestroy(handle: Long)

    /** [TokensNative]'s and [DashpayNative]'s exports. */
    object Jni : DashpayWritesNative {
        override fun sendContactRequest(
            walletHandle: Long, senderIdentityId: ByteArray, recipientIdentityId: ByteArray, intent: Int,
            leaveOutShieldedAddress: Boolean, accountLabel: String?, autoAcceptProof: ByteArray?,
            signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): LongArray? = TokensNative.sendContactRequestV2(
            walletHandle, senderIdentityId, recipientIdentityId, intent, leaveOutShieldedAddress, accountLabel,
            autoAcceptProof, signerHandle, coreSignerHandle, waitResultOut,
        )

        override fun sendContactRequestFromQr(
            walletHandle: Long, senderIdentityId: ByteArray, uri: String, intent: Int,
            leaveOutShieldedAddress: Boolean, signerHandle: Long, coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): LongArray? = DashpayNative.sendContactRequestFromQrV2(
            walletHandle, senderIdentityId, uri, intent, leaveOutShieldedAddress, signerHandle, coreSignerHandle,
            waitResultOut,
        )

        override fun acceptContactRequest(
            walletHandle: Long, requestHandle: Long, leaveOutShieldedAddress: Boolean, signerHandle: Long,
            coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): LongArray? = TokensNative.acceptContactRequestV2(
            walletHandle, requestHandle, leaveOutShieldedAddress, signerHandle, coreSignerHandle, waitResultOut,
        )

        override fun setContactInfo(
            walletHandle: Long, identityId: ByteArray, contactId: ByteArray, alias: String?, note: String?,
            displayHidden: Boolean, signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): Int = DashpayNative.setContactInfoV2(
            walletHandle, identityId, contactId, alias, note, displayHidden, signerHandle, coreSignerHandle,
            waitResultOut,
        )

        override fun createOrUpdateProfile(
            walletHandle: Long, identityId: ByteArray, displayName: String?, publicMessage: String?,
            avatarUrl: String?, avatarBytes: ByteArray?, coreAddressAction: Int, coreAddressBytes: ByteArray?,
            platformAddressAction: Int, platformAddressBytes: ByteArray?, shieldedAddressAction: Int,
            shieldedAddressBytes: ByteArray?, doCreate: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = DashpayNative.createOrUpdateProfileWithAddressesV2(
            walletHandle, identityId, displayName, publicMessage, avatarUrl, avatarBytes, coreAddressAction,
            coreAddressBytes, platformAddressAction, platformAddressBytes, shieldedAddressAction,
            shieldedAddressBytes, doCreate, signerHandle, waitResultOut,
        )

        override fun managedIdentity(walletHandle: Long, identityId: ByteArray): Long =
            TokensNative.getManagedIdentity(walletHandle, identityId)

        override fun incomingContactRequest(identityHandle: Long, senderId: ByteArray): Long =
            TokensNative.getIncomingContactRequest(identityHandle, senderId)

        override fun contactRequestDestroy(handle: Long) = TokensNative.contactRequestDestroy(handle)

        override fun managedIdentityDestroy(handle: Long) = TokensNative.managedIdentityDestroy(handle)
    }
}
