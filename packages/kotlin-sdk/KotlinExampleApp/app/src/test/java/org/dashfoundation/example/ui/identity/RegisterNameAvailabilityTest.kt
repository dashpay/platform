package org.dashfoundation.example.ui.identity

import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RegisterNameAvailabilityTest {

    @Test
    fun `should enable Register only for a label the check reported available`() {
        val available = parseNameAvailability(
            "alice",
            """{"label":"alice","valid":true,"available":true,"isContested":false,""" +
                """"message":"✅ Username is available"}""",
        )
        assertTrue(available.available)
        assertEquals("alice", available.label)
        assertEquals("Available", available.text)
        assertTrue(canRegisterName("alice", available, isSubmitting = false))
    }

    @Test
    fun `should keep Register disabled for a taken label`() {
        // The tombstoned label of the QA run: valid, but not available.
        val taken = parseNameAvailability(
            "qa",
            """{"label":"qa","valid":true,"available":false,"isContested":true,""" +
                """"message":"❌ Username is already taken"}""",
        )
        assertFalse(taken.available)
        assertTrue(taken.isContested)
        assertEquals("❌ Username is already taken", taken.text)
        assertFalse(canRegisterName("qa", taken, isSubmitting = false))
    }

    @Test
    fun `should keep Register disabled for an invalid label`() {
        val invalid = parseNameAvailability(
            "a",
            """{"label":"a","valid":false,"available":false,"message":"❌ Invalid username format"}""",
        )
        assertEquals("Invalid label", invalid.text)
        assertFalse(canRegisterName("a", invalid, isSubmitting = false))
    }

    @Test
    fun `should keep Register disabled without an answer`() {
        assertFalse(parseNameAvailability("alice", null).available)
        assertFalse(parseNameAvailability("alice", """{"valid":true}""").available)
        // Pending check (null), blank label, or a registration in flight.
        assertFalse(canRegisterName("alice", null, isSubmitting = false))
        val available = NameAvailability("alice", "Available", available = true)
        assertFalse(canRegisterName("", available, isSubmitting = false))
        assertFalse(canRegisterName("alice", available, isSubmitting = true))
    }

    @Test
    fun `should not use an available answer for a different label`() {
        // "alice" was checked and is available; the user then typed a taken
        // name and tapped before the screen redrew.
        val aliceAvailable = NameAvailability("alice", "Available", available = true)
        assertFalse(canRegisterName("qa", aliceAvailable, isSubmitting = false))
        assertTrue(canRegisterName(" alice ", aliceAvailable, isSubmitting = false))
    }

    @Test
    fun `should not offer again a name submitted from this screen`() {
        // Registration landed (or joined a contest); Rust's check can still
        // call the normalized name available, and a second preorder would be
        // paid and then refused.
        val again = parseNameAvailability(
            "Alice",
            """{"label":"Alice","valid":true,"available":true,"normalizedLabel":"a11ce",""" +
                """"isContested":true,"message":"✅ Username is available"}""",
        )
        assertEquals("a11ce", again.normalizedLabel)
        val shown = nameAvailabilityForVisit(again, setOf("a11ce"))
        assertFalse(shown.available)
        assertEquals("Already submitted from this screen", shown.text)
        assertFalse(canRegisterName("Alice", shown, isSubmitting = false))
        // A genuinely different name is still offered.
        val other = NameAvailability("bob", "Available", available = true, normalizedLabel = "b0b")
        assertTrue(nameAvailabilityForVisit(other, setOf("a11ce")).available)
    }

    @Test
    fun `should register a contested name only with the fund shown for it`() = runTest {
        val contested = NameAvailability("alice", "Available", available = true, isContested = true)
        assertFalse("not read yet", contestFundAllowsRegistration(contested, null))
        val fund = readContestFund("alice") { 10_000_000_000L }
        assertTrue(contestFundAllowsRegistration(contested, fund))
        assertEquals(10_000_000_000L, maxContestFund(contested, fund))
        assertEquals("0.1 DASH (10000000000 credits)", contestFundText(fund))

        val ofAnotherName = ContestFund.Known("bob", 10_000_000_000L)
        assertFalse(contestFundAllowsRegistration(contested, ofAnotherName))
        val none = ContestFund.Known("alice", null)
        assertFalse(contestFundAllowsRegistration(contested, none))
        assertEquals("None", contestFundText(none))
    }

    @Test
    fun `should show why the fund could not be read and not register`() = runTest {
        val contested = NameAvailability("alice", "Available", available = true, isContested = true)
        val failed = readContestFund("alice") { error("no connection") }
        assertEquals("no connection", contestFundText(failed))
        assertFalse(contestFundAllowsRegistration(contested, failed))
    }

    @Test
    fun `should state no fund for a name that is not contested`() {
        val regular = NameAvailability("a-long-regular-name-2", "Available", available = true)
        assertTrue(contestFundAllowsRegistration(regular, null))
        assertEquals(null, maxContestFund(regular, ContestFund.Known(regular.label, 5L)))
    }
}
