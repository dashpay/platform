package org.dashfoundation.dashsdk.persistence

import org.dashfoundation.dashsdk.ffi.ChainForkRowsData
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity

/**
 * [ChainForkStoreTest] on the JVM. The plan of a fork is made by a stand-in, so
 * these tests are about what the store hands over and writes. The instrumented
 * `ChainForkStoreFfiTest` runs the same cases against Rust.
 *
 * With `-PhostJniLibs` (see `build.gradle.kts`) they run against Rust here too.
 */
class ChainForkStoreJvmTest : ChainForkStoreTest() {
    override val host: ForkHost =
        if (System.getProperty("hostJniLibs").toBoolean()) NativeForkHost else StandInForkHost
}

/** The round of `FFIPersister::store_chain_truncation`, with a plan simple enough for these cases. */
private object StandInForkHost : ForkHost {
    override val rules: StoreRules = GoldenStoreRules

    override fun follow(
        handler: PlatformWalletPersistenceHandler,
        walletId: ByteArray,
        height: Int,
        removed: List<ByteArray>,
        unconfirmed: List<ByteArray>,
        restored: List<ByteArray>,
    ): ForkHost.Answer {
        check(handler.onChangesetBegin(walletId) == 0)
        var gone = emptyList<ByteArray>()
        val code = try {
            val rows = handler.onLoadChainForkRows(walletId, height, restored.packed())
            val replaced = chunks(rows.replacedTxids, 32)
            val kept = replaced.filterIndexed { i, txid ->
                removed.none(txid::contentEquals) &&
                    (rows.replacedFlags[i].toInt() != 0 || unconfirmed.any(txid::contentEquals))
            }
            gone = (removed + replaced.filter { txid -> kept.none(txid::contentEquals) }).distinctBy { it.toHex() }
            val spent = settledSpends(rows, height, gone, kept)
            val unspent = restored.filter { coin ->
                gone.none { it.contentEquals(outpointTxid(coin)) } && coin.toHex() !in spent
            }
            handler.onFollowChainFork(walletId, height, gone.packed(), kept.packed(), unspent.packed())
        } catch (_: Exception) {
            // The trampoline turns an exception into the plain code.
            1
        }
        val end = handler.onChangesetEnd(walletId, success = code == 0)
        return if (code != 0) ForkHost.Answer(code, emptyList()) else ForkHost.Answer(end, gone.takeIf { end == 0 }.orEmpty())
    }

    /** What the rows that settle their spends spend, by link or by their bytes. */
    private fun settledSpends(
        rows: ChainForkRowsData,
        height: Int,
        gone: List<ByteArray>,
        kept: List<ByteArray>,
    ): Set<String> {
        var coinsAt = 0
        var bytesAt = 0
        return chunks(rows.spenderTxids, 32).flatMapIndexed { i, txid ->
            val coins = rows.spenderCoins.copyOfRange(coinsAt, coinsAt + rows.spenderCoinCounts[i] * 36)
            val bytes = rows.spenderTxBytes.copyOfRange(bytesAt, bytesAt + rows.spenderTxLengths[i])
            coinsAt += coins.size
            bytesAt += bytes.size
            val flags = rows.spenderFlags[i].toInt()
            val seen = rules.sharedTransactionContext(
                rows.spenderContexts[i],
                flags and ChainForkRowsData.FLAG_WALLET_HAS_PART != 0,
                flags and ChainForkRowsData.FLAG_INSTANT_LOCK != 0,
                flags and ChainForkRowsData.FLAG_LOCKED_ASSET_LOCK != 0,
            )
            val locked = flags and ChainForkRowsData.FLAG_WALLET_HAS_PART.inv() != 0
            val settled = gone.none(txid::contentEquals) &&
                (locked || kept.any(txid::contentEquals) || seen.inBlock && rows.spenderHeights[i] <= height)
            if (settled) chunks(coins, 36) + inputsOf(bytes) else emptyList()
        }.mapTo(HashSet()) { it.toHex() }
    }

    override fun sendLocks(
        handler: PlatformWalletPersistenceHandler,
        walletId: ByteArray,
        txids: List<ByteArray>,
    ): Int = handler.onWalletChangesetInstantLocks(walletId, txids.packed(), txids.size)

    override fun sendPayment(
        handler: PlatformWalletPersistenceHandler,
        walletId: ByteArray,
        payment: DashpayPaymentEntity,
    ): Int = with(payment) {
        handler.onPersistDashpayPayment(
            walletId, ownerIdentityId, counterpartyIdentityId, amountDuffs, directionRaw, statusRaw, txid, memo,
        )
    }
}
