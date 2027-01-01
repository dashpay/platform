package org.dashfoundation.example.ui.wallet

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Whom a shield pays: this wallet, or someone else once the form has said so. */
class ShieldRecipientTest {
    private val own = ByteArray(43) { 1 }
    private val other = ByteArray(43) { 2 }

    @Test
    fun `should tell this wallet's address from another one`() {
        assertEquals(ShieldRecipient.OWN, ShieldRecipient.of(own.copyOf(), own))
        assertEquals(ShieldRecipient.SOMEONE_ELSE, ShieldRecipient.of(other, own))
    }

    @Test
    fun `should never take an address it cannot check for someone else's`() {
        assertEquals(ShieldRecipient.NOT_KNOWN, ShieldRecipient.of(other, null))
        assertEquals(ShieldRecipient.NOT_KNOWN, ShieldRecipient.of(null, own))
        assertTrue(shieldRecipientRefusal(ShieldRecipient.NOT_KNOWN, ShieldRecipient.NOT_KNOWN)!!.contains("Nothing was sent"))
    }

    @Test
    fun `should send only what the form showed at the tap`() {
        assertNull(shieldRecipientRefusal(ShieldRecipient.OWN, ShieldRecipient.OWN))
        assertNull(shieldRecipientRefusal(ShieldRecipient.SOMEONE_ELSE, ShieldRecipient.SOMEONE_ELSE))
        assertTrue(shieldRecipientRefusal(ShieldRecipient.SOMEONE_ELSE, ShieldRecipient.OWN)!!.contains("Review it"))
        assertTrue(shieldRecipientRefusal(ShieldRecipient.OWN, ShieldRecipient.SOMEONE_ELSE)!!.contains("Review it"))
    }
}
