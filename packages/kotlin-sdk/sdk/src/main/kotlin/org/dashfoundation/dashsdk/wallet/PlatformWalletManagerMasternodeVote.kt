package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.MasternodeVoteNative
import org.dashfoundation.dashsdk.voting.VoteChoice
import org.dashfoundation.dashsdk.voting.encodeIndexValuesJson

// A masternode vote signed with the wallet's own HD voting key. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerMasternodeVote.swift`,
// kept in its own file as there. The key is found and derived inside Rust
// (`platform_wallet::wallet::masternode_vote`) through this manager's
// mnemonic resolver, so no voting private key is handed to Kotlin.
// Everything here is marshalling.

/**
 * Cast a wallet-owned masternode's vote on a contested resource (a contested
 * DPNS name), signed with the wallet's `ProviderVotingKeys` key that the
 * masternode registered as its voting key, and wait for Platform's proof of
 * the recorded vote. Returns the `ProviderVotingKeys` index of the key that
 * signed (a `u32`).
 *
 * The wallet finds which of its voting keys the masternode registered,
 * derives it through the mnemonic resolver (the seed never becomes
 * resident), signs and broadcasts. The voting private key never reaches
 * Kotlin.
 *
 * This call asks nothing of the user. A host that requires device
 * authentication before a vote authenticates first and then calls this.
 *
 * @param walletId the 32-byte id of the wallet that owns the masternode.
 * @param proTxHash the masternode's 32-byte pro_tx_hash in **wire order**,
 *   as the wallet's masternode list carries it.
 * @param dataContractId base58 id of the contract the poll belongs to.
 * @param documentTypeName the contested document type, for example `"domain"`.
 * @param indexName the contested index, for example `"parentNameAndLabel"`.
 * @param indexValues the index values naming the contested resource, encoded
 *   as `VoteCasting.castVote` takes them (`ContestedIndexValue.text` for text).
 * @param choice the vote.
 * @param votingKeyIndexHint a `ProviderVotingKeys` index already known for
 *   this key, such as a previous call's result. Rust verifies it, it is not
 *   trusted; null scans the wallet's voting pool. A value outside `0..=4294967295`
 *   is refused before any call.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError the wallet's
 *   `NotFound` when it does not know the masternode or holds no voting key
 *   with the registered hash (nothing was signed or sent); a signing-key
 *   error when the wallet's mnemonic cannot be read; Platform's own refusals
 *   otherwise. A `maybeSent` delivery means the vote may have been recorded:
 *   read the masternode's vote on the poll before voting again, since
 *   Platform refuses a repeat of the recorded choice and counts every changed
 *   choice against the masternode's vote changes.
 */
suspend fun PlatformWalletManager.castMasternodeContestedResourceVote(
    walletId: ByteArray,
    proTxHash: ByteArray,
    dataContractId: String,
    documentTypeName: String,
    indexName: String,
    indexValues: List<String>,
    choice: VoteChoice,
    votingKeyIndexHint: Long? = null,
): Long = teardownGate.op {
    require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
    require(proTxHash.size == 32) { "proTxHash must be exactly 32 bytes, got ${proTxHash.size}" }
    val contender = (choice as? VoteChoice.TowardsIdentity)?.contenderIdentityId
    mapNativeErrors {
        MasternodeVoteNative.castContestedResourceVote(
            managerHandle,
            walletId,
            proTxHash,
            dataContractId,
            documentTypeName,
            indexName,
            encodeIndexValuesJson(indexValues),
            choice.discriminant,
            contender,
            votingKeyIndexHint != null,
            votingKeyIndexHint ?: 0L,
            mnemonicResolverHandle,
        )
    }
}
