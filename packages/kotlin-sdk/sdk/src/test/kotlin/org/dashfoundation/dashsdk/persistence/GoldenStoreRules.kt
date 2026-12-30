package org.dashfoundation.dashsdk.persistence

/**
 * Rust's answers for JVM tests, which cannot load the native library. They are
 * read from a table that `rs-unified-sdk-jni` writes from the real rules and
 * checks (`should_keep_the_rule_table_the_kotlin_tests_answer_from`), so no
 * rule is written a second time here.
 */
internal object GoldenStoreRules : StoreRules {
    private val table: Map<String, String> =
        checkNotNull(javaClass.getResource("/golden/store_rules.txt")).readText().trim().lines()
            .associate { it.substringBeforeLast(' ') to it.substringAfterLast(' ') }

    private fun answer(question: String): String =
        checkNotNull(table[question]) { "the rule table has no answer for `$question`" }

    override fun sharedTransactionContext(
        storedContext: Int,
        walletHasPart: Boolean,
        hasInstantLock: Boolean,
        fundsLockedAssetLock: Boolean,
    ): SharedTransactionContext = SharedTransactionContext.unpack(
        answer("context $storedContext $walletHasPart $hasInstantLock $fundsLockedAssetLock").toInt(),
    )

    override fun sharedTransactionKeepsBlock(
        storedContext: Int,
        blockHeight: Int,
        forkHeight: Int,
        othersSyncedHeight: Int,
    ): Boolean {
        val block = blockHeight.compareTo(forkHeight)
        val others = othersSyncedHeight.compareTo(forkHeight)
        return answer("keeps $storedContext $block $others").toBooleanStrict()
    }

    override fun sweepWinnerSettles(
        ownSweep: Boolean,
        winnerIsMined: Boolean,
        tookCoin: Boolean,
        hasRow: Boolean,
        storedContext: Int,
        walletHasPart: Boolean,
        hasInstantLock: Boolean,
        fundsLockedAssetLock: Boolean,
    ): Boolean = answer(
        "winner $ownSweep $winnerIsMined $tookCoin $hasRow $storedContext $walletHasPart $hasInstantLock " +
            "$fundsLockedAssetLock",
    ).toBooleanStrict()

    override fun claimCounts(
        ownClaim: Boolean,
        storedContext: Int,
        walletHasPart: Boolean,
        hasInstantLock: Boolean,
        fundsLockedAssetLock: Boolean,
    ): Boolean = answer(
        "claim $ownClaim $storedContext $walletHasPart $hasInstantLock $fundsLockedAssetLock",
    ).toBooleanStrict()

    override fun dashpayPaymentStatusAfterFork(direction: Int, status: Int): Int =
        answer("payment $direction $status").toInt()
}
