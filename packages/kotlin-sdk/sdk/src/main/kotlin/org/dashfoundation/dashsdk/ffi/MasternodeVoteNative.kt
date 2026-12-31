package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for a masternode vote signed with the wallet's own HD
 * voting key (`platform_wallet_manager_masternode_cast_contested_resource_vote_with_wait_result`),
 * implemented in `rs-unified-sdk-jni/src/masternode_vote.rs`. The public
 * wrapper is `PlatformWalletManager.castMasternodeContestedResourceVote`
 * (`wallet/PlatformWalletManagerMasternodeVote.kt`).
 *
 * The descriptor is checked only at runtime: change both sides together and
 * keep `FfiSmokeTest.shouldBindTheDpnsContestSymbolsAndRejectInvalidInput` passing.
 *
 * [castContestedResourceVote] takes the evidence of its wait as `CreditsNative` does
 * (`rs-unified-sdk-jni/src/wait_result.rs`): `waitResultOut` is null for none
 * or a one-element array that receives the text on success. No text means
 * none was asked for or none was written.
 */
internal object MasternodeVoteNative {
    init { NativeLoader.ensureLoaded() }

    /**
     * Descriptor
     * `(J[B[BLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;ZJJ)J`.
     * Returns the `ProviderVotingKeys` index of the key that signed (a `u32`).
     * A [voteChoice] outside a byte, or a hint outside a `u32`, is refused
     * before any call.
     */
    external fun castContestedResourceVote(
        managerHandle: Long,
        walletId: ByteArray,
        proTxHash: ByteArray,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValuesJson: String,
        voteChoice: Int,
        contenderIdentityId: String?,
        hasVotingKeyIndexHint: Boolean,
        votingKeyIndexHint: Long,
        mnemonicResolverHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long
}
