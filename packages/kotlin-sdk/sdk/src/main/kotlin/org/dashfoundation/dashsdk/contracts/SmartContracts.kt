package org.dashfoundation.dashsdk.contracts

import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.waitEvidenceResult
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.SmartContractsNative
import org.dashfoundation.dashsdk.voting.MasternodeVotingSigner
import org.dashfoundation.dashsdk.wallet.op

/**
 * Contracts with code (protocol version 17): what a node can be asked about them, and the vote
 * of an evonode in a poll about one. Kotlin counterpart of the Swift SDK's
 * `SDK+SmartContracts.swift`; reach it through `Sdk.smartContracts`. A contract is called and
 * managed with the `ManagedPlatformWallet` extensions `callSmartContract` and
 * `actOnSmartContract`.
 *
 * Every read is proved. Identifiers are base58 strings; a list of `limit` 0 has the SDK's
 * default of 100 entries. Every call runs under the SDK's query gate, so closing the SDK waits
 * for it.
 */
class SmartContracts internal constructor(private val sdk: Sdk) {

    /**
     * Which versions of a contract run and wait, and whether its code may run at all; null for
     * a contract without code, and for one that does not exist.
     */
    suspend fun state(contractId: String): ContractExecutionState? =
        ask("state") { put("contractId", contractId) }

    /** The versions of a contract, by number, from the one after [startAfter]. */
    suspend fun versions(
        contractId: String,
        startAfter: UInt? = null,
        limit: Int = 0,
    ): Map<UInt, ContractVersion> = askAll("versions") {
        put("contractId", contractId)
        startAfter?.let { put("startAfter", it.toLong()) }
        page(limit)
    }

    /**
     * The modules (base64) with these hashes (base64), whichever contracts use them. Null for one
     * that is not stored.
     */
    suspend fun modules(codeHashes: List<String>): Map<String, String?> =
        askAll("modules") { strings("codeHashes", codeHashes) }

    /** The credits in each of these buckets of a contract. */
    suspend fun credits(contractId: String, buckets: List<String>): Map<String, ULong> =
        askAll("credits") {
            put("contractId", contractId)
            strings("buckets", buckets)
        }

    /** The names of the buckets of a contract credits were put in, after [startAfter]. */
    suspend fun buckets(
        contractId: String,
        startAfter: String? = null,
        limit: Int = 0,
    ): List<String> = askAll("buckets") {
        put("contractId", contractId)
        startAfter?.let { put("startAfter", it) }
        page(limit)
    }

    /** These receipts of a contract, null for one never written or no longer kept. */
    suspend fun receipts(
        contractId: String,
        receiptIds: List<String>,
    ): Map<String, ContractReceipt?> = askAll("receipts") {
        put("contractId", contractId)
        strings("receiptIds", receiptIds)
    }

    /** The calls a contract scheduled, by id, from the one after [startAfter]. */
    suspend fun jobs(
        contractId: String,
        startAfter: String? = null,
        limit: Int = 0,
    ): Map<String, ContractJob> = askAll("jobs") {
        put("contractId", contractId)
        startAfter?.let { put("startAfter", it) }
        page(limit)
    }

    /** One call a contract scheduled; null once it is done or cancelled. */
    suspend fun job(contractId: String, jobId: String): ContractJob? = ask("job") {
        put("contractId", contractId)
        put("jobId", jobId)
    }

    /** These polls about contracts, null for one that is not open. */
    suspend fun polls(pollIds: List<String>): Map<String, ContractPoll?> =
        askAll("polls") { strings("pollIds", pollIds) }

    /** The open polls, those with the fewest votes in favour first. */
    suspend fun openPolls(
        startAfter: OpenContractPoll? = null,
        limit: Int = 0,
    ): List<OpenContractPoll> = askAll("openPolls") {
        startAfter?.let { put("startAfter", SmartContractJson.json.encodeToJsonElement(it)) }
        page(limit)
    }

    /**
     * The votes in an open poll, by the evonode's pro_tx_hash: base58 of the bytes Core displays
     * as hex.
     */
    suspend fun pollVotes(
        pollId: String,
        startAfter: String? = null,
        limit: Int = 0,
    ): Map<String, StoredContractVote> = askAll("pollVotes") {
        put("pollId", pollId)
        startAfter?.let { put("startAfter", it) }
        page(limit)
    }

    /** The vote of one evonode in an open poll, named as [pollVotes] names it. */
    suspend fun pollVote(pollId: String, proTxHash: String): StoredContractVote? =
        ask("pollVote") {
            put("pollId", pollId)
            put("proTxHash", proTxHash)
        }

    /**
     * The id the tokens of a contract's bucket are held under: what the token balance reads take
     * in place of an identity's id. The main bucket's are held under the contract's own id.
     */
    fun tokenHolderId(contractId: String, bucket: String): String =
        mapNativeErrors { SmartContractsNative.tokenHolderId(contractId, bucket) }
            ?: throw DashSdkError.InternalError("SmartContractsNative.tokenHolderId returned nothing")

    /**
     * Vote for an evonode in a poll about a contract ([inFavour] true): that its node is ready
     * to run a version. Or withdraw its vote ([inFavour] false). The vote is free. Platform
     * decides whether it is accepted: only an evonode's counts, in a poll that is open, and it
     * changes a limited number of times.
     *
     * @param subject what the poll is about, [ContractPoll.subject].
     * @param proTxHash 32-byte pro_tx_hash in wire order, as
     *   [org.dashfoundation.dashsdk.voting.EmergencySwitches.vote] takes it.
     * @param votingPrivateKey 32-byte masternode voting private key; not stored.
     */
    suspend fun vote(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Boolean,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
    ) {
        sendVote(contractId, subject, inFavour, proTxHash, votingPrivateKey, wantWaitResult = false)
    }

    /**
     * [vote], also returning the evidence of the vote's wait: the same vote, refused and failing
     * exactly as [vote] is. A returned result means the vote went through, whatever it holds:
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
    suspend fun voteWithWaitResult(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Boolean,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
    ): WaitEvidenceResult = waitEvidenceResult(
        sendVote(contractId, subject, inFavour, proTxHash, votingPrivateKey, wantWaitResult = true),
    )

    private suspend fun sendVote(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Boolean,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        wantWaitResult: Boolean,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            SmartContractsNative.vote(
                sdk.handle,
                contractId,
                SmartContractJson.encode(subject),
                inFavour,
                proTxHash,
                votingPrivateKey,
                sdk.network.ffiValue,
                wantWaitResult,
            )
        }
    }

    /**
     * The vote of the `votingPrivateKey` overload with [voter], the signer of the evonode's
     * stored voting key. Call it inside `PlatformWalletManager.withStoredMasternodeVotingKey`,
     * which supplies [voter].
     *
     * @throws IllegalStateException when [voter] is used after its call ended.
     */
    suspend fun vote(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Boolean,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
    ) {
        sendVote(contractId, subject, inFavour, proTxHash, voter, wantWaitResult = false)
    }

    /**
     * [vote], also returning the evidence of the vote's wait: the same vote, refused and failing
     * exactly as [vote] is. A returned result means the vote went through, whatever it holds:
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
    suspend fun voteWithWaitResult(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Boolean,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
    ): WaitEvidenceResult = waitEvidenceResult(
        sendVote(contractId, subject, inFavour, proTxHash, voter, wantWaitResult = true),
    )

    private suspend fun sendVote(
        contractId: String,
        subject: ContractPollSubject,
        inFavour: Boolean,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
        wantWaitResult: Boolean,
    ): String? = voter.withSignerHandle(sdk.network, proTxHash) { signerHandle, checkedHash ->
        sdk.queryGate.op {
            mapNativeErrors {
                SmartContractsNative.voteWithSigner(
                    sdk.handle,
                    contractId,
                    SmartContractJson.encode(subject),
                    inFavour,
                    checkedHash,
                    voter.votingAddress,
                    signerHandle,
                    wantWaitResult,
                )
            }
        }
    }

    private suspend inline fun <reified T : Any> ask(
        question: String,
        crossinline build: JsonObjectBuilder.() -> Unit,
    ): T? {
        val query = buildJsonObject {
            put("\$type", question)
            build()
        }
        return sdk.queryGate.op {
            mapNativeErrors { SmartContractsNative.query(sdk.handle, query.toString()) }
                ?.let { SmartContractJson.decode<T>(it) }
        }
    }

    /** [ask] for what a node always answers. */
    private suspend inline fun <reified T : Any> askAll(
        question: String,
        crossinline build: JsonObjectBuilder.() -> Unit,
    ): T = ask<T>(question, build)
        ?: throw DashSdkError.InternalError("SmartContractsNative.query returned nothing")

    private fun JsonObjectBuilder.page(limit: Int) {
        if (limit != 0) put("limit", limit)
    }

    private fun JsonObjectBuilder.strings(name: String, values: List<String>) =
        put(name, SmartContractJson.json.encodeToJsonElement(values))
}
