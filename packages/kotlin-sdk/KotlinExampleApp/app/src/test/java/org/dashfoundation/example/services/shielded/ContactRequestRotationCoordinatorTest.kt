package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.example.services.shielded.ContactRequestRotationCoordinator.Key
import org.dashfoundation.example.services.shielded.ContactRequestRotationCoordinator.State
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Every rotation pays, a repeated one included: the holder never lets one start on top of another. */
@OptIn(ExperimentalCoroutinesApi::class)
class ContactRequestRotationCoordinatorTest {

    private val key = Key("aa", "bb", "cc")

    @Test
    fun `should pay once for two taps, also from a screen opened again`() = runTest {
        val coordinator = ContactRequestRotationCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))
        val proof = CompletableDeferred<State>()
        var paid = 0

        assertTrue(coordinator.start(key) { paid++; proof.await() })
        assertEquals(State.Sending, coordinator.states.value[key])
        assertFalse(coordinator.start(key) { paid++; State.Sent })
        assertTrue("another contact is its own", coordinator.start(key.copy(contactIdHex = "dd")) { State.Sent })

        proof.complete(State.Sent)
        assertEquals(State.Sent, coordinator.states.value[key])
        assertEquals(1, paid)
    }

    /** One that settled or sent nothing may be followed by another the user asks for. */
    @Test
    fun `should start another one after one that is settled`() = runTest {
        val coordinator = ContactRequestRotationCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))
        for (ended in listOf(State.Sent, State.Ended("refused", unsettled = false), State.Ended(null, unsettled = false))) {
            assertTrue(coordinator.start(key) { ended })
            assertEquals(ended, coordinator.states.value[key])
        }
    }

    @Test
    fun `should start no other one after one that may have been paid for`() = runTest {
        val coordinator = ContactRequestRotationCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))
        assertTrue(coordinator.start(key) { State.Ended("may have gone through", unsettled = true) })
        assertFalse(coordinator.start(key) { State.Sent })
        assertEquals(State.Ended("may have gone through", unsettled = true), coordinator.states.value[key])
    }

    /** A failure nobody read says nothing about the payment. */
    @Test
    fun `should hold after a failure it was not told about`() = runTest {
        val coordinator = ContactRequestRotationCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))
        coordinator.start(key) { throw OutOfMemoryError("heap") }
        assertEquals(State.Ended("heap", unsettled = true), coordinator.states.value[key])
        assertFalse(coordinator.start(key) { State.Sent })
    }
}
