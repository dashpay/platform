package org.dashfoundation.example.ui.contracts

import kotlinx.serialization.json.JsonObject
import org.dashfoundation.example.util.LenientJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The values a delete of an index-only document carries. */
class DocumentDeleteByValuesTest {

    private fun parse(json: String) = LenientJson.parseToJsonElement(json) as JsonObject

    @Test
    fun `should carry the document's own properties and its creation time, and no other system field`() {
        val found = """{"${'$'}id":"d","${'$'}ownerId":"o","${'$'}type":"like","${'$'}createdAt":1700000000000,"postId":"p","stars":5}"""
        assertEquals(
            parse("""{"postId":"p","stars":5,"${'$'}createdAt":1700000000000}"""),
            indexOnlyDeleteValues(parse(found)),
        )
        assertEquals("o", documentOwner(found))
    }

    /** A search result names every system field, null for one the document does not have. */
    @Test
    fun `should leave out a creation time the document does not have`() {
        val found = """{"${'$'}id":"d","${'$'}ownerId":"o","${'$'}createdAt":null,"postId":"p"}"""
        assertEquals(parse("""{"postId":"p"}"""), indexOnlyDeleteValues(parse(found)))
    }

    @Test
    fun `should carry every property, also one named like a wrapper or a system field`() {
        val found = """{"${'$'}id":"d","${'$'}ownerId":"o","data":{"x":1},"postId":"p","id":"i","ownerId":"w"}"""
        assertEquals(
            parse("""{"data":{"x":1},"postId":"p","id":"i","ownerId":"w"}"""),
            indexOnlyDeleteValues(parse(found)),
        )
        assertEquals("o", documentOwner(found))
    }

    @Test
    fun `should start empty when the screen was not opened from a search result`() {
        assertEquals("{}", indexOnlyDeleteValuesText(""))
        assertEquals("{}", indexOnlyDeleteValuesText("not json"))
        assertNull(documentOwner(""))
    }
}
