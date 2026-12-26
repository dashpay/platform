package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for contracts with code (protocol version 17): mirrors
 * `rs-unified-sdk-jni/src/smart_contracts.rs`.
 *
 * Internal: the public API is [org.dashfoundation.dashsdk.contracts.SmartContracts] and the
 * `ManagedPlatformWallet` extensions of `ManagedPlatformWalletSmartContracts.kt`, one native
 * call each. `sdk` is `Sdk.handle`, `walletHandle` a live wallet handle and `signerHandle` a
 * live signer handle. Errors throw [DashSDKException].
 */
internal object SmartContractsNative {

    /** The answer to [queryJson], or null when what it asks for does not exist. */
    external fun query(sdk: Long, queryJson: String): String?

    /** The id the tokens of [bucket] of [contractId] are held under, base58. */
    external fun tokenHolderId(contractId: String, bucket: String): String?

    /**
     * Vote in a poll about [contractId], or withdraw the vote, and wait for the response.
     *
     * @param voterProTxHash 32 bytes in wire order (the reverse of the hex Core displays).
     * @param votingPrivateKey the 32-byte masternode voting private key; not stored.
     * @param networkOrd `Network.ffiValue`.
     */
    external fun vote(
        sdk: Long,
        contractId: String,
        subjectJson: String,
        inFavour: Boolean,
        voterProTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        networkOrd: Int,
        wantWaitResult: Boolean,
    ): String?

    /** The vote of [vote], signed by [signerHandle] with the key of [votingAddress] (20 bytes). */
    external fun voteWithSigner(
        sdk: Long,
        contractId: String,
        subjectJson: String,
        inFavour: Boolean,
        voterProTxHash: ByteArray,
        votingAddress: ByteArray,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** Call a method, signed by [identityId], an identity of the wallet. */
    external fun call(
        walletHandle: Long,
        identityId: ByteArray,
        contractId: ByteArray,
        callJson: String,
        signerHandle: Long,
    ): String?

    /** Do anything else an identity of the wallet can do with a contract. */
    external fun act(
        walletHandle: Long,
        identityId: ByteArray,
        contractId: ByteArray,
        actionJson: String,
        signerHandle: Long,
    ): String?
}
