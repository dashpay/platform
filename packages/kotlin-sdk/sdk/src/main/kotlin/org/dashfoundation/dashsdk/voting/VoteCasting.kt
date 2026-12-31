package org.dashfoundation.dashsdk.voting

import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.waitEvidenceResult
import org.dashfoundation.dashsdk.wallet.op

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.TransactionsNative

/**
 * A contested-resource vote choice — Kotlin mirror of Swift's
 * `ContestedResourceVoteChoice`. The [discriminant] matches the FFI's
 * `vote_choice` byte (0 TowardsIdentity, 1 Abstain, 2 Lock).
 */
sealed class VoteChoice(val discriminant: Int) {
    /** Vote for a specific contender (base58 identity id). */
    data class TowardsIdentity(val contenderIdentityId: String) : VoteChoice(0)

    /** Abstain from the contest. */
    data object Abstain : VoteChoice(1)

    /** Vote that nobody should win the contested resource. */
    data object Lock : VoteChoice(2)
}

/**
 * Masternode contested-resource vote bridge — port of the vote-casting slice
 * of `SDK.castContestedResourceVote` (driven by Swift `ContestDetailView`).
 * Thin wrapper over [TransactionsNative]; no orchestration lives here (see
 * `packages/kotlin-sdk/CLAUDE.md`). The SDK handle is supplied by the caller
 * (`Sdk.handle`); the ECDSA_HASH160 voting key and signer are derived
 * Rust-side from [votingPrivateKey], so the key bytes are not stored.
 */
class VoteCasting internal constructor() {

    /**
     * Cast a masternode contested-resource vote and wait for the response —
     * mirrors Swift `SDK.castContestedResourceVote`'s parameter order.
     *
     * Builds a `ResourceVote` over the vote poll `(dataContractId,
     * documentTypeName, indexName, indexValues)` with [choice], signs it with
     * the masternode voting key derived from [votingPrivateKey], and
     * broadcasts it for [proTxHash].
     *
     * A vote from a non-masternode wallet is expected to be rejected by
     * Platform with an authorization-style error — the correct deterministic
     * outcome (surfaced as a thrown exception).
     *
     * @param indexValues Index values (DPNS: `["dash", label]`), read
     *   Rust-side in this order: a value starting with a backslash (`\`) is
     *   text with that one backslash removed; else a `0x`-prefixed value is
     *   hex bytes; else the value is text. Encode text with
     *   [ContestedIndexValue.text] (a DPNS label normalized to `0xf0rd` must
     *   be sent as `\0xf0rd`) and bytes with [ContestedIndexValue.bytes].
     * @param proTxHash 32-byte masternode pro_tx_hash in **wire order** — the
     *   orientation `Txid` stores, which is what a parsed ProRegTx yields and
     *   what a wallet holds internally. NOT the byte order of the hex Core
     *   displays, which is its reverse.
     *
     *   Not interchangeable: Platform identifies masternodes by the opposite
     *   orientation (`ProTxHash` is declared `#[hash_newtype(forward)]`,
     *   `Txid` is not), so the Rust side reverses these bytes before deriving
     *   the voter identity. Passing display order asks Platform for an
     *   identity that has never existed, and the vote is rejected as having no
     *   voter identity.
     * @param votingPrivateKey 32-byte masternode voting private key.
     * @param networkOrd `Network.ffiValue` (0 Mainnet, 1 Testnet, 2 Devnet,
     *   3 Regtest).
     */
    suspend fun castVote(
        sdk: org.dashfoundation.dashsdk.Sdk,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: List<String>,
        choice: VoteChoice,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        networkOrd: Int,
    ) {
        sendCastVote(sdk, dataContractId, documentTypeName, indexName, indexValues, choice, proTxHash, votingPrivateKey, networkOrd, wantWaitResult = false)
    }

    /**
     * [castVote], also returning the evidence of the vote's wait: the same vote, refused and failing
     * exactly as [castVote] is. A returned result means the vote went through, whatever it holds:
     * - [WaitEvidenceResult.Available]: what Rust verified of the wait, the receipt, the proof's
     *   guarantee and the state before the vote's block;
     * - [WalletWriteEvidenceResult.NotWritten]: the call returned no evidence, a bug on the Rust
     *   side, which logs it, or a JVM that could not hold its text;
     * - [WalletWriteEvidenceResult.Unreadable]: evidence this SDK version cannot read, with what
     *   did not read.
     *
     * Neither of the last two means that the vote failed, so neither is a reason to send it
     * again.
     */
    suspend fun castVoteWithWaitResult(
        sdk: org.dashfoundation.dashsdk.Sdk,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: List<String>,
        choice: VoteChoice,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        networkOrd: Int,
    ): WaitEvidenceResult =
        waitEvidenceResult(sendCastVote(sdk, dataContractId, documentTypeName, indexName, indexValues, choice, proTxHash, votingPrivateKey, networkOrd, wantWaitResult = true))

    private suspend fun sendCastVote(
        sdk: org.dashfoundation.dashsdk.Sdk,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: List<String>,
        choice: VoteChoice,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        networkOrd: Int,
        wantWaitResult: Boolean,
    ): String? = sdk.queryGate.op {
        require(proTxHash.size == 32) { "proTxHash must be 32 bytes, got ${proTxHash.size}" }
        require(votingPrivateKey.size == 32) {
            "votingPrivateKey must be 32 bytes, got ${votingPrivateKey.size}"
        }
        val contender = (choice as? VoteChoice.TowardsIdentity)?.contenderIdentityId
        mapNativeErrors {
            TransactionsNative.castContestedResourceVote(
                sdk.handle,
                dataContractId,
                documentTypeName,
                indexName,
                encodeIndexValuesJson(indexValues),
                choice.discriminant,
                contender,
                proTxHash,
                votingPrivateKey,
                networkOrd,
                wantWaitResult,
            )
        }
    }

    /**
     * Cast a masternode contested-resource vote signed by [voter], the signer of one stored
     * voting key, and wait for the response: the vote of the `votingPrivateKey` overload,
     * for a key the app stores
     * ([org.dashfoundation.dashsdk.security.MasternodeVotingKeyStore]) rather than one
     * pasted for the call. Port of Swift
     * `SDK.castContestedResourceVote(..., votingAddress:, signer:)`
     * (`PlatformQueryExtensions.swift`).
     *
     * Call it inside `PlatformWalletManager.withStoredMasternodeVotingKey`, which supplies
     * [voter]. Rust builds the ECDSA_HASH160 voting key from the voter's voting address and
     * asks the signer to sign with it. The voter's signer and [sdk] both stay alive until
     * the call returns.
     *
     * @param indexValues as for the `votingPrivateKey` overload.
     * @param proTxHash 32-byte masternode pro_tx_hash in **wire order**, as
     *   for the `votingPrivateKey` overload.
     * @param voter the signer of the masternode's stored voting key.
     * @throws IllegalStateException when [voter] is used after its call ended.
     */
    suspend fun castVote(
        sdk: org.dashfoundation.dashsdk.Sdk,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: List<String>,
        choice: VoteChoice,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
    ) {
        sendCastVote(sdk, dataContractId, documentTypeName, indexName, indexValues, choice, proTxHash, voter, wantWaitResult = false)
    }

    /**
     * [castVote], also returning the evidence of the vote's wait: the same vote, refused and failing
     * exactly as [castVote] is. A returned result means the vote went through, whatever it holds:
     * - [WaitEvidenceResult.Available]: what Rust verified of the wait, the receipt, the proof's
     *   guarantee and the state before the vote's block;
     * - [WalletWriteEvidenceResult.NotWritten]: the call returned no evidence, a bug on the Rust
     *   side, which logs it, or a JVM that could not hold its text;
     * - [WalletWriteEvidenceResult.Unreadable]: evidence this SDK version cannot read, with what
     *   did not read.
     *
     * Neither of the last two means that the vote failed, so neither is a reason to send it
     * again.
     */
    suspend fun castVoteWithWaitResult(
        sdk: org.dashfoundation.dashsdk.Sdk,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: List<String>,
        choice: VoteChoice,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
    ): WaitEvidenceResult =
        waitEvidenceResult(sendCastVote(sdk, dataContractId, documentTypeName, indexName, indexValues, choice, proTxHash, voter, wantWaitResult = true))

    private suspend fun sendCastVote(
        sdk: org.dashfoundation.dashsdk.Sdk,
        dataContractId: String,
        documentTypeName: String,
        indexName: String,
        indexValues: List<String>,
        choice: VoteChoice,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
        wantWaitResult: Boolean,
    ): String? = voter.withSignerHandle(sdk.network, proTxHash) { signerHandle, checkedHash ->
        sdk.queryGate.op {
            val contender = (choice as? VoteChoice.TowardsIdentity)?.contenderIdentityId
            mapNativeErrors {
                TransactionsNative.castContestedResourceVoteWithSigner(
                    sdk.handle,
                    dataContractId,
                    documentTypeName,
                    indexName,
                    encodeIndexValuesJson(indexValues),
                    choice.discriminant,
                    contender,
                    checkedHash,
                    voter.votingAddress,
                    signerHandle,
                    wantWaitResult,
                )
            }
        }
    }
}
