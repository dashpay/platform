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
                longArrayOf(1, 2, 3, 4, 5, Long.MAX_VALUE, 7, 8, 9, 10, 1, 3),
            ),
        )
        assertTrue(!Dashpay.KeyExchangeContactSyncResult.of(LongArray(12)).wrappingKeyUnavailable)
    }

    @Test
    fun `should refuse a report of another length`() {
        assertThrows(IllegalStateException::class.java) {
            Dashpay.KeyExchangeContactSyncResult.of(LongArray(11))
        }
    }
}
