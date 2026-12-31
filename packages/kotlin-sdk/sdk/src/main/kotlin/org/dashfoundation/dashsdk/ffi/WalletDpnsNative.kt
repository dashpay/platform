package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for an identity's DPNS names and contests on a wallet
 * (`platform_wallet_sync_dpns_names`,
 * `platform_wallet_fetch_contest_vote_state`), implemented in
 * `rs-unified-sdk-jni/src/wallet_dpns_names.rs`. The public wrappers are
 * `ManagedPlatformWallet.syncDpnsNames` and `fetchContestVoteState`
 * (`wallet/ManagedPlatformWalletDpnsNames.kt`).
 *
 * The method descriptors are checked only at runtime: change both sides
 * together and keep `FfiSmokeTest.shouldBindTheDpnsContestSymbolsAndRejectInvalidInput`
 * passing.
 */
internal object WalletDpnsNative {
    init { NativeLoader.ensureLoaded() }

    /** Descriptor `(J[B)J`: the number of labels the sync added (a `u32`). */
    external fun syncDpnsNames(walletHandle: Long, identityId: ByteArray): Long

    /**
     * Descriptor `(J[BLjava/lang/String;)Ljava/lang/String;`: the contest's
     * JSON (see `ContestVoteState`), or null when the wallet finds no such
     * contest for the identity.
     */
    external fun fetchContestVoteState(walletHandle: Long, identityId: ByteArray, label: String): String?
}
