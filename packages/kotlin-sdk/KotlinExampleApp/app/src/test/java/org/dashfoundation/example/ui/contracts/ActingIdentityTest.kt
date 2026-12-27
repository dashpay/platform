package org.dashfoundation.example.ui.contracts

import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.example.util.Base58
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

/** Which identity Document Actions preselects as the document loads. */
class ActingIdentityTest {

    private fun identity(byte: Byte) = IdentityEntity(identityId = ByteArray(32) { byte }, networkRaw = 1)

    private val first = identity(1)
    private val owner = identity(2)
    private val identities = listOf(first, owner)
    private val ownerBase58 = Base58.encode(owner.identityId)

    @Test
    fun shouldPreselectTheOwnerOnceTheDocumentIsLoaded() {
        // The list is there before the document is, and a deleted document never loads
        assertSame(first, actingIdentityFor(null, identities, ownerBase58 = null))
        assertSame(owner, actingIdentityFor(null, identities, ownerBase58))
    }

    @Test
    fun shouldKeepTheIdentityPickedByHand() {
        assertSame(first, actingIdentityFor(first, identities, ownerBase58 = null))
        assertSame(first, actingIdentityFor(first, identities, ownerBase58))
    }

    @Test
    fun shouldFallBackToTheFirstIdentityWhenTheOwnerIsNotOurs() {
        val stranger = Base58.encode(ByteArray(32) { 9 })
        assertSame(first, actingIdentityFor(null, identities, stranger))
        assertNull(actingIdentityFor(null, emptyList(), stranger))
    }
}
