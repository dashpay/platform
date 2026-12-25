package org.dashfoundation.example.services.transitions

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class StateTransitionDefinitionsTest {

    @Test
    fun `document create routes to its dedicated bridged screen`() {
        val definition = StateTransitionDefinitions.byKey("documentCreate")

        assertNotNull(definition)
        assertTrue(definition!!.executable)
        assertEquals(DedicatedTransition.CREATE_DOCUMENT, definition.dedicatedRoute)
        assertEquals(listOf("contractId", "documentType"), definition.inputs.map { it.name })
    }

    @Test
    fun shouldListTheRawKeyMasternodeVoteOnlyAmongTheDebugEntries() {
        val debug = StateTransitionDefinitions.catalog(includeDebugOnly = true)
        val release = StateTransitionDefinitions.catalog(includeDebugOnly = false)

        assertTrue(debug.any { it.key == "masternodeVote" })
        assertFalse(release.any { it.key == "masternodeVote" })
        assertTrue(release.any { it.key == "dpnsUsername" })
        assertEquals(debug.size - 1, release.size)
    }

    /** Screenshots are blocked while such a field is there. */
    @Test
    fun shouldMarkEveryFieldThatTakesAPrivateKey() {
        val forms = StateTransitionDefinitions.catalog(includeDebugOnly = true)

        assertEquals(listOf("masternodeVote"), forms.filter { form -> form.inputs.any { it.isPrivateKey } }.map { it.key })
        for (input in forms.flatMap { it.inputs }) {
            assertEquals(input.name, input.name.contains("privateKey", ignoreCase = true), input.isPrivateKey)
        }
    }
}
