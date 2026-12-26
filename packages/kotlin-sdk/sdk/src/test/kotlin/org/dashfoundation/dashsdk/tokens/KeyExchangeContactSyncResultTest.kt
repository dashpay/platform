package org.dashfoundation.dashsdk.tokens

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The counters of `KeyExchangesNative.syncContactRequests`, in the order
 * `contact_sync_longs` (`rs-unified-sdk-jni/src/key_exchanges.rs`) lays them out.
 */
class KeyExchangeContactSyncResultTest {

    @Test
    fun `should read every counter from its place`() {
        assertEquals(
            Dashpay.KeyExchangeContactSyncResult(
                newRequestCount = 1,
                entriesRead = 2,
                requestsOpened = 3,
                requestsRejected = 4,
                entriesNotYet = 5,
                entriesNotServed = Long.MAX_VALUE,
                bucketsReadCount = 7,
                identitiesWaitingCount = 8,
                unpersistedIdentityCount = 9,
                identitiesReplacedCount = 10,
                wrappingKeyUnavailable = true,
                disposition = Dashpay.KeyExchangeReadDisposition.READ_AGAIN,
            ),
            Dashpay.KeyExchangeContactSyncResult.of(
                longArrayOf(1, 2, 3, 4, 5, Long.MAX_VALUE, 7, 8, 9, 10, 1, 3),
            ),
        )
        assertFalse(Dashpay.KeyExchangeContactSyncResult.of(LongArray(11) + 1L).wrappingKeyUnavailable)
    }

    /** The counts say nothing about it: the wallet does (`KEY_EXCHANGE_READ_*`). */
    @Test
    fun `should take from Rust alone whether a read is complete`() {
        fun dispositionOf(counts: LongArray, raw: Long) =
            Dashpay.KeyExchangeContactSyncResult.of(counts + raw).disposition
        for (counts in listOf(LongArray(11), LongArray(11) { 1 })) {
            assertEquals(
                Dashpay.KeyExchangeReadDisposition.entries.toList(),
                listOf(1L, 2L, 3L).map { dispositionOf(counts, it) },
            )
            // 0 is what a call that failed leaves.
            for (raw in listOf(0L, 4L, -1L)) {
                assertThrows("$raw", IllegalStateException::class.java) { dispositionOf(counts, raw) }
            }
        }
    }

    @Test
    fun `should refuse a report of another length`() {
        assertThrows(IllegalStateException::class.java) {
            Dashpay.KeyExchangeContactSyncResult.of(LongArray(11))
        }
    }

    /** `CONTACT_REQUEST_ROUTE_*` (`rs-platform-wallet-ffi/src/key_exchange_contact_requests.rs`). */
    @Test
    fun `should read every contact request route by its number`() {
        assertEquals(
            listOf(
                Dashpay.ContactRequestRoute.CLASSICAL,
                Dashpay.ContactRequestRoute.KEY_EXCHANGE,
                Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING,
                Dashpay.ContactRequestRoute.CLASSICAL_KEYS_MISSING,
            ),
            (0..3).map(Dashpay.ContactRequestRoute::of),
        )
    }

    /** -1 is what a call with an exception pending returns: never a route. */
    @Test
    fun `should refuse a contact request route it does not know`() {
        for (raw in listOf(-1, 4, 255)) {
            assertThrows(IllegalStateException::class.java) { Dashpay.ContactRequestRoute.of(raw) }
        }
    }
}
