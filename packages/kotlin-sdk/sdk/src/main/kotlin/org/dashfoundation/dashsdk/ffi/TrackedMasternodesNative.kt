package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `platform-wallet-ffi`'s tracked masternode and
 * masternode locator APIs (`platform_wallet_manager_track_masternode`,
 * `platform_wallet_manager_untrack_masternode`,
 * `platform_wallet_manager_set_tracked_masternode_label`,
 * `platform_wallet_manager_list_tracked_masternodes`,
 * `platform_wallet_manager_refresh_tracked_masternode`,
 * `platform_wallet_masternode_capabilities`,
 * `platform_wallet_manager_tracked_masternode_withdraw_with_wait_result`,
 * `platform_wallet_manager_locate_masternode`,
 * `platform_wallet_manager_masternode_verify_key`), implemented in
 * `rs-unified-sdk-jni/src/tracked_masternodes.rs`. The method descriptors
 * there are checked only at runtime: change both sides together, keep the
 * signature test in that file passing and keep
 * `SyncAndAddressSymbolsSmokeTest.shouldBindTheTrackedMasternodeSymbolsAndRejectInvalidInput`
 * passing.
 *
 * A private key, and the locator text that may be one, cross as UTF-8
 * bytes: the JNI layer zeroes its copy, and the array passed in is the
 * caller's to zero. The wallet function behind an export copies the text
 * once more for the call and does not zero that copy. An error's message
 * never contains either.
 *
 * [withdraw] takes the evidence of its wait as `CreditsNative` does
 * (`rs-unified-sdk-jni/src/wait_result.rs`): `waitResultOut` is null for none
 * or a one-element array that receives the text on success. No text means
 * none was asked for or none was written.
 */
internal object TrackedMasternodesNative {
    init { NativeLoader.ensureLoaded() }

    /** The JSON of the new record, decoded by `MasternodeCodec.decodeOne`. A null [label] is no label. */
    external fun track(managerHandle: Long, proTxHash: ByteArray, label: String?): String

    /** Whether a record existed. */
    external fun untrack(managerHandle: Long, proTxHash: ByteArray): Boolean

    /** A null [label] clears it. */
    external fun setLabel(managerHandle: Long, proTxHash: ByteArray, label: String?)

    /** A JSON array of the tracked masternodes, decoded by `MasternodeCodec.decodeList`. */
    external fun list(managerHandle: Long): String

    /** The JSON of the refreshed record. Blocks for the network round trips. */
    external fun refresh(managerHandle: Long, proTxHash: ByteArray): String

    /**
     * The capability bits (0 withdraw, 1 vote, 2 update service, 3 identifies the
     * platform node) of the key roles in [rolesMask] (bit = role discriminant).
     */
    external fun capabilities(rolesMask: Int): Int

    /**
     * The masternode identity's new balance after the withdrawal.
     *
     * @param keyUtf8 the private key text as UTF-8 bytes, so the caller can zero it after the call.
     */
    external fun withdraw(
        managerHandle: Long,
        proTxHash: ByteArray,
        amountCredits: Long,
        role: Int,
        keyUtf8: ByteArray,
        destinationAddress: String?,
        waitResultOut: Array<String?>?,
    ): Long

    /**
     * `{"matches":[…],"platformLookup":0..3,"platformError":string|null}`, decoded by
     * `MasternodeLocateCodec.decode`.
     *
     * @param textUtf8 the locator text as UTF-8 bytes; it may be a private key, so the caller zeroes it after the call.
     */
    external fun locate(managerHandle: Long, textUtf8: ByteArray, searchPlatform: Boolean): String

    /**
     * The verdict of the key against the [role] key of the masternode [proTxHash] (wire
     * order): 0 matches, 1 does not match, 2 unverifiable. Local; no network.
     *
     * @param keyUtf8 the private key text as UTF-8 bytes, so the caller can zero it after the call.
     */
    external fun verifyKey(managerHandle: Long, proTxHash: ByteArray, role: Int, keyUtf8: ByteArray): Int
}
