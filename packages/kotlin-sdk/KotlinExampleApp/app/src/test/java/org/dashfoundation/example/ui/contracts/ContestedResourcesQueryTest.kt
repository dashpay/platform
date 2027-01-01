package org.dashfoundation.example.ui.contracts

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ContestedResourcesQueryTest {

    /** Without start index values the query can answer only the first property: the parent `dash`. */
    @Test
    fun shouldOfferTheIndexValuesThatNarrowTheListToTheContestedNames() {
        val inputs = QUERY_REGISTRY.single { it.name == "getContestedResources" }.inputs.associateBy { it.name }
        for (name in listOf("startIndexValues", "endIndexValues")) {
            assertTrue(name, name in inputs)
            assertFalse(name, inputs.getValue(name).required)
        }
    }
}
