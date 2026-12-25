package org.dashfoundation.dashsdk.persistence

import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The stored mark of a request through a key exchange, as `ContactRequest::came_through_key_exchange`
 * (`rs-platform-wallet/src/wallet/identity/types/dashpay/contact_request.rs`) reads it.
 */
class ContactRequestThroughKeyExchangeTest {

    @Test
    fun `should tell a stored request through a key exchange from the older types`() {
        fun came(coreHeight: Int, sealedKeyLength: Int) = DashpayContactRequestEntity(
            networkRaw = 1,
            ownerIdentityId = ByteArray(32) { 1 },
            contactIdentityId = ByteArray(32) { 2 },
            isOutgoing = false,
            senderKeyIndex = 0,
            recipientKeyIndex = 0,
            accountReference = 0,
            encryptedPublicKey = ByteArray(sealedKeyLength),
            coreHeightCreatedAt = coreHeight,
            createdAtMillis = 0,
        ).cameThroughKeyExchange

        assertEquals("a contactRequest document", false, came(coreHeight = 1_000, sealedKeyLength = 96))
        assertEquals("a privateContactRequest", false, came(coreHeight = 0, sealedKeyLength = 96))
        assertEquals("a privateContactRequestV2", true, came(coreHeight = 0, sealedKeyLength = 0))
        assertEquals("a document with no key is not one", false, came(coreHeight = 1_000, sealedKeyLength = 0))
    }
}
