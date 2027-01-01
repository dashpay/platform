package org.dashfoundation.dashsdk.voting

import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.waitEvidenceResult
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.EmergencySwitchesNative
import org.dashfoundation.dashsdk.wallet.op

/**
 * Emergency switches (protocol version 16): code-defined off switches for single Platform
 * features, flipped by the evonodes with a masternode vote. A share of the evonodes pauses
 * the feature a switch gates; three quarters turn it off for good. Kotlin counterpart of the
 * Swift SDK's `SDK+EmergencySwitches.swift`; reach it through `Sdk.emergencySwitches`.
 *
 * Thin wrapper over [EmergencySwitchesNative]: rs-sdk and Platform decide everything (which
 * switches exist, who may flip one, how often, what a flip does), every read is proved, and
 * nothing is checked here. Every call runs under the SDK's query gate, so closing the SDK
 * waits for it. A switch is named by its camelCase name, as [EmergencySwitchStatus.emergencySwitch]
 * writes it.
 */
class EmergencySwitches internal constructor(private val sdk: Sdk) {

    /**
     * Where every switch stands: the switches that exist at the protocol version of the block
     * that answered the read, in id order, with that block's height and time. Rust picks the
     * switches by that block's protocol version, not by the one the SDK has learned, and
     * decides each one's [EmergencySwitchStatus.paused] against that block's time; when that
     * version is newer than this SDK knows, it lists the switches of the newest version it
     * knows. A switch nobody has voted on is listed with the default status. Throws on a
     * network below protocol version 16, which refuses the query.
     */
    suspend fun snapshot(): EmergencySwitchSnapshot = sdk.queryGate.op {
        val json = mapNativeErrors { EmergencySwitchesNative.getSwitches(sdk.handle) }
            ?: throw DashSdkError.InternalError("EmergencySwitchesNative.getSwitches returned nothing")
        EmergencySwitchSnapshot.fromJson(json)
    }

    /**
     * One page of the evonodes' flips of [emergencySwitch], in pro_tx_hash order.
     *
     * @param startAfterProTxHash the 32-byte wire-order pro_tx_hash of the last flip of the
     *   previous page ([EmergencySwitchFlip.proTxHashBytes]); null for the first page.
     * @param limit the most flips to return; 0 for the SDK's default. A page shorter than
     *   the limit is the last.
     */
    suspend fun flips(
        emergencySwitch: String,
        startAfterProTxHash: ByteArray? = null,
        limit: Int = 0,
    ): List<EmergencySwitchFlip> = sdk.queryGate.op {
        val json = mapNativeErrors {
            EmergencySwitchesNative.getFlips(sdk.handle, emergencySwitch, startAfterProTxHash, limit)
        } ?: throw DashSdkError.InternalError("EmergencySwitchesNative.getFlips returned nothing")
        EmergencySwitchFlip.listFromJson(json)
    }

    /**
     * Flip [emergencySwitch] for an evonode ([flipped] true), or withdraw its flip ([flipped]
     * false), and wait for the response: the vote is signed with the masternode voting key
     * derived from [votingPrivateKey] and broadcast for [proTxHash]. Platform decides whether
     * the vote is accepted (only an evonode's counts, a flip changes a limited number of
     * times, and it is not withdrawn while the feature is paused); a refused vote throws
     * Platform's error.
     *
     * @param proTxHash 32-byte pro_tx_hash in wire order: the orientation `Txid` stores,
     *   which a parsed ProRegTx yields. NOT the byte order of the hex Core displays, which
     *   is its reverse (see [VoteCasting.castVote]).
     * @param votingPrivateKey 32-byte masternode voting private key; not stored.
     */
    suspend fun vote(
        emergencySwitch: String,
        flipped: Boolean,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
    ) {
        sendVote(emergencySwitch, flipped, proTxHash, votingPrivateKey, wantWaitResult = false)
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
        emergencySwitch: String,
        flipped: Boolean,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
    ): WaitEvidenceResult =
        waitEvidenceResult(sendVote(emergencySwitch, flipped, proTxHash, votingPrivateKey, wantWaitResult = true))

    private suspend fun sendVote(
        emergencySwitch: String,
        flipped: Boolean,
        proTxHash: ByteArray,
        votingPrivateKey: ByteArray,
        wantWaitResult: Boolean,
    ): String? = sdk.queryGate.op {
        mapNativeErrors {
            EmergencySwitchesNative.vote(
                sdk.handle,
                emergencySwitch,
                flipped,
                proTxHash,
                votingPrivateKey,
                sdk.network.ffiValue,
                wantWaitResult,
            )
        }
    }

    /**
     * Flip [emergencySwitch] for an evonode, or withdraw its flip, with [voter], the signer of
     * its stored voting key: the vote of the `votingPrivateKey` overload. Kotlin counterpart
     * of the signer form of `SDK.castEmergencySwitchVote` in Swift's
     * `SDK+EmergencySwitches.swift`.
     *
     * Call it inside `PlatformWalletManager.withStoredMasternodeVotingKey`, which supplies
     * [voter]. The voter's signer and the SDK both stay alive until the call returns.
     *
     * @param proTxHash 32-byte pro_tx_hash in wire order, as for the `votingPrivateKey`
     *   overload.
     * @throws IllegalStateException when [voter] is used after its call ended.
     */
    suspend fun vote(
        emergencySwitch: String,
        flipped: Boolean,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
    ) {
        sendVote(emergencySwitch, flipped, proTxHash, voter, wantWaitResult = false)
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
        emergencySwitch: String,
        flipped: Boolean,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
    ): WaitEvidenceResult =
        waitEvidenceResult(sendVote(emergencySwitch, flipped, proTxHash, voter, wantWaitResult = true))

    private suspend fun sendVote(
        emergencySwitch: String,
        flipped: Boolean,
        proTxHash: ByteArray,
        voter: MasternodeVotingSigner,
        wantWaitResult: Boolean,
    ): String? = voter.withSignerHandle(sdk.network, proTxHash) { signerHandle, checkedHash ->
        sdk.queryGate.op {
            mapNativeErrors {
                EmergencySwitchesNative.voteWithSigner(
                    sdk.handle,
                    emergencySwitch,
                    flipped,
                    checkedHash,
                    voter.votingAddress,
                    signerHandle,
                    wantWaitResult,
                )
            }
        }
    }
}
