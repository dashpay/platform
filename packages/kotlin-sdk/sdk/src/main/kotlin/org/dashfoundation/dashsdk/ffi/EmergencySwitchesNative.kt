package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for emergency switches (protocol version 16): mirrors
 * `rs-unified-sdk-jni/src/emergency_switches.rs`, one export per `dash_sdk_emergency_switch*`
 * function of `rs-sdk-ffi` (the two reads and the evonode vote).
 *
 * Internal: the public API is [org.dashfoundation.dashsdk.voting.EmergencySwitches], one
 * native call each. `sdk` is `Sdk.handle` and `signerHandle` a live signer handle. A switch
 * is named by its camelCase name (for example `"stopTransfersToCore"`). Errors throw
 * [DashSDKException].
 */
internal object EmergencySwitchesNative {

    /**
     * Where every switch stands, as a JSON object: the protocol version, height and time of
     * the block that answered, and the switches that exist at that protocol version, in id
     * order. Bridges `dash_sdk_emergency_switches_get`.
     */
    external fun getSwitches(sdk: Long): String?

    /**
     * One page of the evonodes' flips of [switchName], in pro_tx_hash order, as a JSON
     * array. Bridges `dash_sdk_emergency_switch_flips_get`.
     *
     * @param startAfterProTxHash null for the first page, or the 32-byte wire-order
     *   pro_tx_hash of the last flip of the previous page.
     * @param limit must fit a `u16`; 0 for the SDK's default.
     */
    external fun getFlips(
        sdk: Long,
        switchName: String,
        startAfterProTxHash: ByteArray?,
        limit: Int,
    ): String?

    /**
     * Flip [switchName] for an evonode, or withdraw its flip, and wait for the response.
     * Bridges `dash_sdk_emergency_switch_vote_with_wait_result`.
     *
     * @param voterProTxHash 32 bytes in wire order (the reverse of the hex Core displays).
     * @param votingPrivateKey the 32-byte masternode voting private key; not stored.
     * @param networkOrd `Network.ffiValue`.
     */
    external fun vote(
        sdk: Long,
        switchName: String,
        flipped: Boolean,
        voterProTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        networkOrd: Int,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Flip [switchName] for an evonode, or withdraw its flip, with a host signer and wait for
     * the response. Bridges `dash_sdk_emergency_switch_vote_with_signer_with_wait_result`:
     * Rust builds the ECDSA_HASH160 voting key from [votingAddress] and asks [signerHandle] to
     * sign with it.
     *
     * @param voterProTxHash 32 bytes in wire order (the reverse of the hex Core displays).
     * @param votingAddress the 20-byte voting address (hash160 of the compressed voting
     *   public key).
     * @param signerHandle a live signer handle the caller keeps alive for the call.
     */
    external fun voteWithSigner(
        sdk: Long,
        switchName: String,
        flipped: Boolean,
        voterProTxHash: ByteArray,
        votingAddress: ByteArray,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}
