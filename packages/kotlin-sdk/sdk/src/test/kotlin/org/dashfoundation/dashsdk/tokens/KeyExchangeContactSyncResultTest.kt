package org.dashfoundation.dashsdk.tokens

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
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
            ),
            Dashpay.KeyExchangeContactSyncResult.of(
                longArrayOf(1, 2, 3, 4, 5, Long.MAX_VALUE, 7, 8, 9, 10, 1, 3),
            ),
        )
        assertTrue(!Dashpay.KeyExchangeContactSyncResult.of(LongArray(12)).wrappingKeyUnavailable)
    }

    /** What was found, read or refused says nothing about it. */
    @Test
    fun `should be complete only when Rust left nothing for a later read`() {
        val read = longArrayOf(1, 2, 3, 4, 0, 0, 31, 0, 0, 0, 0)
        assertTrue(Dashpay.KeyExchangeContactSyncResult.of(read).isComplete)
        for (left in listOf(4, 5, 7, 8, 9, 10)) {
            val counters = read.copyOf().also { it[left] = 1 }
            assertFalse("counter $left", Dashpay.KeyExchangeContactSyncResult.of(counters).isComplete)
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
