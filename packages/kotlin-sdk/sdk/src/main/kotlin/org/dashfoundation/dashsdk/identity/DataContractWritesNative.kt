package org.dashfoundation.dashsdk.identity

import org.dashfoundation.dashsdk.ffi.IdentityNative

/**
 * The JNI calls behind the writes of [DataContracts], as one seam so unit tests can stand in for
 * the native library, which JVM tests never load. Production uses [Jni]. Both return the contract
 * id and take `waitResultOut`, null for no evidence or a one-element array that receives the text
 * (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface DataContractWritesNative {
    fun create(
        walletHandle: Long, ownerIdentityId: ByteArray, documentsSchemaJson: String, tokensSchemaJson: String?,
        groupsSchemaJson: String?, keywordsJson: String?, description: String?, configJson: String?,
        signerHandle: Long, waitResultOut: Array<String?>?,
    ): ByteArray

    fun update(
        walletHandle: Long, ownerIdentityId: ByteArray, contractId: ByteArray, documentsSchemaJson: String,
        tokensSchemaJson: String?, groupsSchemaJson: String?, keywordsJson: String?, description: String?,
        configJson: String?, expectedCurrentVersion: Long, signerHandle: Long, waitResultOut: Array<String?>?,
    ): ByteArray

    /** [IdentityNative]'s exports. */
    object Jni : DataContractWritesNative {
        override fun create(
            walletHandle: Long, ownerIdentityId: ByteArray, documentsSchemaJson: String, tokensSchemaJson: String?,
            groupsSchemaJson: String?, keywordsJson: String?, description: String?, configJson: String?,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = IdentityNative.createDataContract(
            walletHandle = walletHandle,
            ownerIdentityId = ownerIdentityId,
            documentsSchemaJson = documentsSchemaJson,
            tokensSchemaJson = tokensSchemaJson,
            groupsSchemaJson = groupsSchemaJson,
            keywordsJson = keywordsJson,
            description = description,
            configJson = configJson,
            signerHandle = signerHandle,
            waitResultOut = waitResultOut,
        )

        override fun update(
            walletHandle: Long, ownerIdentityId: ByteArray, contractId: ByteArray, documentsSchemaJson: String,
            tokensSchemaJson: String?, groupsSchemaJson: String?, keywordsJson: String?, description: String?,
            configJson: String?, expectedCurrentVersion: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = IdentityNative.updateDataContractAtReviewedVersion(
            walletHandle = walletHandle,
            ownerIdentityId = ownerIdentityId,
            contractId = contractId,
            documentsSchemaJson = documentsSchemaJson,
            tokensSchemaJson = tokensSchemaJson,
            groupsSchemaJson = groupsSchemaJson,
            keywordsJson = keywordsJson,
            description = description,
            configJson = configJson,
            expectedCurrentVersion = expectedCurrentVersion,
            signerHandle = signerHandle,
            waitResultOut = waitResultOut,
        )
    }
}
