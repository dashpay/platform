package org.dashfoundation.dashsdk.wallet

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/** The numbers of `KeyExchangesNative.latestContactRequests` (`rs-platform-wallet-ffi/src/key_exchange_contact_requests.rs`). */
class LatestContactRequestsTest {

    @Test
    fun `should read each answer from its place`() {
        assertEquals(
            LatestContactRequests(
                sent = LatestContactRequest.KEY_EXCHANGE,
                received = LatestContactRequest.OLDER_TYPE,
                rotation = KeyExchangeRotation.REFERENCES_USED_UP,
            ),
            LatestContactRequests.of(longArrayOf(3, 2, 4)),
        )
        assertEquals(
            LatestContactRequest.entries.toList(),
            (1L..3L).map { LatestContactRequests.of(longArrayOf(it, 1, 1)).sent },
        )
        assertEquals(
            KeyExchangeRotation.entries.toList(),
            (1L..5L).map { LatestContactRequests.of(longArrayOf(1, 1, it)).rotation },
        )
    }

    /** 0 is what a call that failed leaves. A later library can have a number this one does not. */
    @Test
    fun `should refuse an answer it does not know`() {
        for (numbers in listOf(
            longArrayOf(0, 1, 1),
            longArrayOf(4, 1, 1),
            longArrayOf(1, 0, 1),
            longArrayOf(1, 1, 0),
            longArrayOf(1, 1, 6),
            longArrayOf(1, 1),
            longArrayOf(1, 1, 1, 1),
            null,
        )) {
            assertThrows("${numbers?.toList()}", IllegalStateException::class.java) { LatestContactRequests.of(numbers) }
        }
    }
}
