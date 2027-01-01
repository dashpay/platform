package org.dashfoundation.example.ui.masternodes

import kotlinx.coroutines.CompletableDeferred
import org.dashfoundation.dashsdk.wallet.IdentityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.dashsdk.wallet.MasternodeKeyVerification
import org.dashfoundation.dashsdk.wallet.MasternodeLocateMatch
import org.dashfoundation.dashsdk.wallet.MasternodeLocateResult
import org.dashfoundation.dashsdk.wallet.MasternodeLocatorMatchKind
import org.dashfoundation.dashsdk.wallet.MasternodePlatformLookup
import org.dashfoundation.dashsdk.wallet.MasternodeSource
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout

/** A wire-order proTxHash of one repeated byte. */
internal fun hash(fill: Int): ByteArray = ByteArray(32) { fill.toByte() }

/** A tracked masternode record as the SDK returns it. */
internal fun record(
    fill: Int,
    label: String? = null,
    isEvonode: Boolean = true,
    status: Int = 0,
    payoutAddress: String? = "yPayout",
    registered: Boolean = false,
): PlatformMasternode = PlatformMasternode(
    proTxHash = hash(fill),
    hasRegistration = registered,
    registrationHeight = if (registered) 1_000 else 0,
    orderIndex = 0,
    typeIndex = 0,
    isEvonode = isEvonode,
    revoked = false,
    revocationReason = 0,
    status = status,
    txCount = 0,
    collateralTxid = null,
    collateralVout = 0,
    ownerKeyHash = if (registered) ByteArray(20) { 1 } else null,
    votingKeyHash = null,
    serviceAddress = "1.2.3.4:9999",
    platformHttpPort = if (isEvonode) 443 else null,
    ownerAddress = if (registered) "yOwner" else null,
    votingAddress = null,
    operatorPublicKey = null,
    platformNodeId = null,
    payoutAddress = payoutAddress,
    operatorPseudoAddress = null,
    platformNodeAddress = null,
    operatorInWallet = false,
    operatorAccountType = 0,
    operatorKeyIndex = 0,
    platformInWallet = false,
    platformAccountType = 0,
    platformKeyIndex = 0,
    platformOwnershipChecked = false,
    source = MasternodeSource.TRACKED,
    label = label,
)

/** One match of a search. */
internal fun match(
    fill: Int,
    inWallet: Boolean = false,
    alreadyTracked: Boolean = false,
    roles: List<MasternodeKeyRole> = emptyList(),
): MasternodeLocateMatch = MasternodeLocateMatch(
    proTxHash = hash(fill),
    serviceAddress = "1.2.3.4:9999",
    platformHttpPort = 443,
    operatorPublicKey = ByteArray(48),
    votingKeyId = ByteArray(20),
    platformNodeId = null,
    isValid = true,
    isEvonode = true,
    matchedBy = if (roles.isEmpty()) MasternodeLocatorMatchKind.PRO_TX_HASH else MasternodeLocatorMatchKind.KEY,
    matchedKeys = roles,
    inWalletId = if (inWallet) ByteArray(32) { 9 } else null,
    alreadyTracked = alreadyTracked,
)

internal fun found(vararg matches: MasternodeLocateMatch): MasternodeLocateResult =
    MasternodeLocateResult(matches.toList(), MasternodePlatformLookup.NOT_NEEDED, null)

/** One withdrawal the fake was asked for. */
internal data class WithdrawCall(
    val amountCredits: Long,
    val role: MasternodeKeyRole,
    val key: String,
    val destinationAddress: String?,
)

/**
 * The SDK calls of one wallet manager, answered from memory. A `…Gate`
 * holds its call back until the test completes it, so a test can change the
 * manager while the call runs.
 */
internal class FakeCalls(
    override val durable: Boolean = true,
    records: List<PlatformMasternode> = emptyList(),
) : TrackedMasternodeCalls {
    val records = records.toMutableList()
    var listReads = 0
    var listFailure: Throwable? = null

    var locate: (String, Boolean) -> MasternodeLocateResult = { _, _ -> found() }
    var locateGate: CompletableDeferred<Unit>? = null
    val searches = mutableListOf<Pair<String, Boolean>>()

    var trackFailure: Throwable? = null
    val tracked = mutableListOf<Pair<Int, String?>>()

    var refreshes = 0
    var refresh: (PlatformMasternode) -> PlatformMasternode = { it }
    var refreshFailure: Throwable? = null

    var labelFailure: Throwable? = null
    var untrackFailure: Throwable? = null

    var roles: List<MasternodeKeyRole> = listOf(MasternodeKeyRole.OWNER, MasternodeKeyRole.OWNER_PAYOUT)

    /** What a withdrawal from a balance may be: the balance less a reserve of 0.004 DASH, from 0.0002836 DASH. */
    var amounts: (Long) -> IdentityWithdrawalAmounts = { balance ->
        IdentityWithdrawalAmounts(
            minimum = 28_360_000L,
            maximum = (balance - 400_000_000L).takeIf { it >= 28_360_000L },
            feeReserve = 400_000_000L,
        )
    }
    val amountReads = mutableListOf<Long>()

    /** What a withdrawal pays out: the amount less a Core fee of 0.0002736 DASH. */
    var payout: (Long) -> WithdrawalPayout = {
        WithdrawalPayout(coreFee = 27_360_000L, payout = it - 27_360_000L, minimum = 28_360_000L)
    }

    /** The local key check: its verdict, or a throw. Each check is recorded as role and key. */
    var verifyKey: (MasternodeKeyRole, String) -> MasternodeKeyVerification = { _, _ -> MasternodeKeyVerification.MATCHES }
    val keyChecks = mutableListOf<Pair<MasternodeKeyRole, String>>()
    var verifyKeyGate: CompletableDeferred<Unit>? = null

    var withdraw: (WithdrawCall) -> Long = { 0 }
    var withdrawGate: CompletableDeferred<Unit>? = null
    val withdrawals = mutableListOf<WithdrawCall>()

    private fun indexOf(proTxHash: ByteArray) = records.indexOfFirst { it.proTxHash.contentEquals(proTxHash) }

    override suspend fun tracked(): List<PlatformMasternode> {
        listReads++
        listFailure?.let { throw it }
        return records.toList()
    }

    override suspend fun locate(query: String, searchPlatform: Boolean): MasternodeLocateResult {
        searches += query to searchPlatform
        locateGate?.await()
        return locate.invoke(query, searchPlatform)
    }

    override suspend fun track(proTxHash: ByteArray, label: String?): PlatformMasternode {
        trackFailure?.let { throw it }
        tracked += proTxHash[0].toInt() to label
        return record(proTxHash[0].toInt(), label?.takeIf { it.isNotBlank() }).also { records += it }
    }

    override suspend fun untrack(proTxHash: ByteArray): Boolean {
        untrackFailure?.let { throw it }
        val at = indexOf(proTxHash)
        if (at >= 0) records.removeAt(at)
        return at >= 0
    }

    override suspend fun setLabel(proTxHash: ByteArray, label: String?) {
        labelFailure?.let { throw it }
        val at = indexOf(proTxHash)
        val old = records[at]
        records[at] = record(proTxHash[0].toInt(), label?.takeIf { it.isNotBlank() }, old.isEvonode)
    }

    override suspend fun refresh(proTxHash: ByteArray): PlatformMasternode {
        refreshes++
        refreshFailure?.let { throw it }
        val at = indexOf(proTxHash)
        return refresh.invoke(records[at]).also { records[at] = it }
    }

    override suspend fun verifyKey(
        proTxHash: ByteArray,
        role: MasternodeKeyRole,
        key: String,
    ): MasternodeKeyVerification {
        keyChecks += role to key
        verifyKeyGate?.await()
        return verifyKey.invoke(role, key)
    }

    override suspend fun withdrawalRoles(): List<MasternodeKeyRole> = roles

    override suspend fun withdrawalAmounts(balance: Long): IdentityWithdrawalAmounts {
        amountReads += balance
        return amounts(balance)
    }

    override suspend fun withdrawalPayout(amount: Long): WithdrawalPayout = payout(amount)

    override suspend fun withdraw(
        proTxHash: ByteArray,
        amountCredits: Long,
        role: MasternodeKeyRole,
        key: String,
        destinationAddress: String?,
    ): Long {
        val call = WithdrawCall(amountCredits, role, key, destinationAddress)
        withdrawals += call
        withdrawGate?.await()
        return withdraw.invoke(call)
    }
}
