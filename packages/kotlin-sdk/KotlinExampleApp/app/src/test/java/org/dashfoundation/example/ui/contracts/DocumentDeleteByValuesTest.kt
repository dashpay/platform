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

    @Test
    fun `should read the properties from a nested data object`() {
        assertEquals(
            parse("""{"postId":"p"}"""),
            indexOnlyDeleteValues(parse("""{"id":"d","ownerId":"o","data":{"postId":"p"}}""")),
        )
        assertEquals("o", documentOwner("""{"id":"d","ownerId":"o"}"""))
    }

    @Test
    fun `should start empty when the screen was not opened from a search result`() {
        assertEquals("{}", indexOnlyDeleteValuesText(""))
        assertEquals("{}", indexOnlyDeleteValuesText("not json"))
        assertNull(documentOwner(""))
    }
}
