package org.dashfoundation.example.ui.wallet

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LatestReadTest {

    @Test
    fun shouldDropTheAnswerOfAReadThatStartedBeforeANewerOne() {
        val reads = LatestRead()
        // The read on entering the screen is still running when Delete Wallet starts its own.
        val onEntering = reads.begin()
        val forDeleteWallet = reads.begin()

        // Whichever answers first or last, only the newer one may set the count.
        assertFalse(reads.isLatest(onEntering))
        assertTrue(reads.isLatest(forDeleteWallet))
    }

    @Test
    fun shouldKeepTheAnswerOfTheOnlyRead() {
        val reads = LatestRead()
        assertTrue(reads.isLatest(reads.begin()))
    }
}
