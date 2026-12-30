package org.dashfoundation.example.ui.dashpay

import org.dashfoundation.example.util.Base58
import org.junit.Assert.assertEquals
import org.junit.Test

class DashPayContactNameTest {

    private val contact = ByteArray(32) { (it + 1).toByte() }

    /** A sentence names a contact without a name as the app names an identity elsewhere: by its base58 id. */
    @Test
    fun `should name a contact without a name by its identity id`() {
        assertEquals(Base58.encode(contact).take(12) + "…", dashPayContactNameInText(contact, " ", null, null))
        assertEquals("bob", dashPayContactNameInText(contact, null, " ", " bob "))
        assertEquals("Bob", dashPayContactNameInText(contact, "Bob", "Robert", "bob"))
    }
}
