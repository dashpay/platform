package org.dashfoundation.dashsdk.tokens

import org.junit.Assert.assertEquals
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
                longArrayOf(1, 2, 3, 4, 5, Long.MAX_VALUE, 7, 8, 9, 10, 1),
            ),
        )
        assertTrue(!Dashpay.KeyExchangeContactSyncResult.of(LongArray(11)).wrappingKeyUnavailable)
    }

    @Test
    fun `should refuse a report of another length`() {
        assertThrows(IllegalStateException::class.java) {
            Dashpay.KeyExchangeContactSyncResult.of(LongArray(10))
        }
    }

    @Test
    fun `should decode every contact request route discriminant`() {
        assertEquals(Dashpay.ContactRequestRoute.CLASSICAL, Dashpay.ContactRequestRoute.of(0))
        assertEquals(0, Dashpay.ContactRequestRoute.CLASSICAL.raw)
        assertEquals(Dashpay.ContactRequestRoute.KEY_EXCHANGE, Dashpay.ContactRequestRoute.of(1))
        assertEquals(1, Dashpay.ContactRequestRoute.KEY_EXCHANGE.raw)
        assertEquals(Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING, Dashpay.ContactRequestRoute.of(2))
        assertEquals(2, Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING.raw)
    }

    @Test
    fun `should refuse an unknown contact request route`() {
        for (raw in listOf(-1, 3, 255)) {
            assertThrows(IllegalStateException::class.java) {
                Dashpay.ContactRequestRoute.of(raw)
            }
        }
    }
}
