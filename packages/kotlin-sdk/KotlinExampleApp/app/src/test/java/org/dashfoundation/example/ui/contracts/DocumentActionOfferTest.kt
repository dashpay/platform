package org.dashfoundation.example.ui.contracts

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.example.ui.components.RecipientSelection
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** Whom Document Actions offers a replace, delete or transfer. */
class DocumentActionOfferTest {

    private fun schema(json: String) = Json.parseToJsonElement(json).jsonObject

    private val plain = schema("""{"type": "object", "documentsMutable": true}""")

    /** The rule of the test plan's `noticeboard` contract that lets its owner pin any notice. */
    private val notice = schema(
        """{"type": "object", "permissions": {"contractOwnerPins":
            {"roles": "${'$'}contractOwner", "actions": ["replace"], "fields": ["status"]}}}""",
    )

    @Test
    fun shouldOfferOnlyTheOwnerAnActionOnATypeWithoutPermissions() {
        assertTrue(mayOfferDocumentAction(plain, ownerBase58 = "owner", actingBase58 = "owner"))
        assertFalse(mayOfferDocumentAction(plain, ownerBase58 = "owner", actingBase58 = "other"))
        assertFalse(mayOfferDocumentAction(schema = null, ownerBase58 = "owner", actingBase58 = "other"))
    }

    @Test
    fun shouldLeaveATypeWithPermissionsToPlatform() {
        assertTrue(mayOfferDocumentAction(notice, ownerBase58 = "owner", actingBase58 = "other"))
        assertTrue(mayOfferDocumentAction(notice, ownerBase58 = "owner", actingBase58 = "owner"))
        // No rule at all grants nothing, which is Platform's to say as well
        val sealed = schema("""{"type": "object", "permissions": {}}""")
        assertTrue(mayOfferDocumentAction(sealed, ownerBase58 = "owner", actingBase58 = "other"))
    }

    @Test
    fun shouldOfferNothingBeforeTheDocumentAndAnIdentityAreThere() {
        for (type in listOf(plain, notice)) {
            assertFalse(mayOfferDocumentAction(type, ownerBase58 = null, actingBase58 = "other"))
            assertFalse(mayOfferDocumentAction(type, ownerBase58 = null, actingBase58 = null))
            assertFalse(mayOfferDocumentAction(type, ownerBase58 = "owner", actingBase58 = null))
        }
    }

    @Test
    fun shouldDropAPickedRecipientOnceItOwnsTheDocument() {
        val picked = RecipientSelection(identityIdHex = "0b", label = "bob")
        assertSame(picked, transferRecipientFor(picked, ownerIdHex = null))
        assertSame(picked, transferRecipientFor(picked, ownerIdHex = "0a"))
        assertNull(transferRecipientFor(picked, ownerIdHex = "0b"))
        assertNull(transferRecipientFor(null, ownerIdHex = "0a"))
    }
}
