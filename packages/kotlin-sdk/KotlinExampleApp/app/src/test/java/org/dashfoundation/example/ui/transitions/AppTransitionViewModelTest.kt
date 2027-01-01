package org.dashfoundation.example.ui.transitions

import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.identity.AppTransitionException
import org.dashfoundation.dashsdk.identity.AppTransitionOutcome
import org.dashfoundation.dashsdk.identity.AppTransitionReview
import org.dashfoundation.dashsdk.identity.AppTransitionSigningKey
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.ParsedBatchedTransition
import org.dashfoundation.dashsdk.identity.ParsedStateTransition
import org.dashfoundation.dashsdk.identity.ParsedStateTransitionKind
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.identity.SignedAppTransition
import org.dashfoundation.example.services.shielded.InMemoryPreferences
import org.dashfoundation.example.services.transitions.SignedAppTransitionStore
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.util.Base64

/** Reviewing, signing and submitting a state transition an app built. */
@OptIn(ExperimentalCoroutinesApi::class)
class AppTransitionViewModelTest {

    private val owner = ByteArray(32) { 3 }
    private val preferences = InMemoryPreferences()
    private val store = SignedAppTransitionStore(preferences)

    private fun summary(kind: ParsedStateTransitionKind, details: String? = null) = ParsedStateTransition(
        kindName = "Kind", ownerId = owner, isSigned = false, userFeeIncrease = 0, complete = details == null,
        serialized = ByteArray(0), details = details, kind = kind,
    )

    private fun review(kind: ParsedStateTransitionKind = ParsedStateTransitionKind.Other) = AppTransitionReview(
        owner, ByteArray(32) { 4 },
        AppTransitionSigningKey(-1, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH, KeyType.ECDSA_SECP256K1),
        summary(kind),
    )

    private inner class Calls(
        override val walletIdHex: String = "aa",
        val reviewed: AppTransitionReview = review(),
        val outcome: () -> AppTransitionOutcome = { AppTransitionOutcome.Confirmed },
    ) : AppTransitionCalls {
        val submissions = mutableListOf<Pair<String, Boolean>>()
        var signError: Exception? = null
        var refreshed: ByteArray? = null
        override suspend fun review(transition: ByteArray) = reviewed
        override suspend fun sign(transition: ByteArray, expectedKeyId: Int, expectedHash: ByteArray): SignedAppTransition {
            signError?.let { throw it }
            assertEquals(-1, expectedKeyId)
            assertArrayEquals(ByteArray(32) { 4 }, expectedHash)
            return SignedAppTransition(transition + 9, ByteArray(32) { 5 })
        }
        override suspend fun submit(signedBytes: ByteArray, mayHaveBeenSent: Boolean): AppTransitionOutcome {
            // Whatever happens next, the store already says the bytes may have been sent.
            assertTrue(store.load(NETWORK)!!.mayHaveBeenSent)
            submissions += signedBytes.joinToString("") { "%02x".format(it) } to mayHaveBeenSent
            return outcome()
        }
        override suspend fun refreshIdentity(identityId: ByteArray) { refreshed = identityId }
    }

    private fun model() = AppTransitionViewModel(store, NETWORK)

    private fun signed(calls: Calls) = model().apply {
        editBytes("0102")
        review(calls)
        sign(calls)
    }

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should take nothing new while the stored transition cannot be read, until it is read or discarded`() = runTest {
        val key = stringPreferencesKey("signed_app_transition.$NETWORK")
        preferences.edit { it[key] = "not a record" }
        val model = model()
        assertTrue(model.loadFailed)
        assertFalse(model.acceptsNew)
        assertNotNull(model.error)

        model.load()
        assertTrue("still unreadable", model.loadFailed)
        assertFalse(model.acceptsNew)

        model.discardUnreadable()
        assertFalse(model.loadFailed)
        assertNull(model.error)
        assertTrue(model.acceptsNew)
        assertNull(store.load(NETWORK))
    }

    @Test
    fun `should read hex and both base64 alphabets`() {
        val bytes = byteArrayOf(-5, -1, 0, 7)
        assertArrayEquals(bytes, transitionBytes(" FBff\n0007 "))
        assertArrayEquals(bytes, transitionBytes(Base64.getEncoder().encodeToString(bytes)))
        assertArrayEquals(bytes, transitionBytes(Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)))
        for (text in listOf("", "  ", "not bytes!", "a")) assertNull(text, transitionBytes(text))
    }

    @Test
    fun `should sign what was reviewed, store it and send exactly those bytes`() {
        val calls = Calls()
        val model = signed(calls)
        assertEquals("010209", model.stored?.signedHex)
        assertFalse(model.stored!!.mayHaveBeenSent)
        assertTrue(calls.submissions.isEmpty())

        model.submit(calls)
        assertEquals(listOf("010209" to false), calls.submissions)
        assertTrue(model.result!!.text.startsWith("Confirmed"))
        assertNull("done with", model.stored)
        assertTrue(model.acceptsNew)
    }

    @Test
    fun `should send the same bytes again after a pending result, also after a relaunch`() = runTest {
        val calls = Calls(outcome = { AppTransitionOutcome.Pending })
        signed(calls).submit(calls)

        val relaunched = model()
        assertTrue(relaunched.stored!!.mayHaveBeenSent)
        assertFalse("no new transition while one is unfinished", relaunched.acceptsNew)
        relaunched.editBytes("ff")
        assertEquals("", relaunched.bytesText)
        relaunched.submit(calls)
        assertEquals(listOf("010209" to false, "010209" to true), calls.submissions)
    }

    @Test
    fun `should keep the first submission's state when nothing was sent`() {
        val notSent = Calls(outcome = { AppTransitionOutcome.NotSent })
        val model = signed(notSent)
        model.submit(notSent)
        assertFalse(model.stored!!.mayHaveBeenSent)

        val refused = Calls(outcome = { throw DashSdkError.NotFound("wallet removed") })
        model.submit(refused)
        assertFalse(model.stored!!.mayHaveBeenSent)
        assertNotNull(model.error)
    }

    @Test
    fun `should keep a transition that may have been sent when the call fails without an answer`() {
        val calls = Calls(outcome = { throw IllegalStateException("no answer") })
        val model = signed(calls)
        model.submit(calls)
        assertTrue(model.stored!!.mayHaveBeenSent)
    }

    @Test
    fun `should end a transition Platform refused and name the refusal`() {
        for (outcome in listOf(
            AppTransitionOutcome.Stale, AppTransitionOutcome.InsufficientCredits, AppTransitionOutcome.Rejected("why"),
        )) {
            val calls = Calls(outcome = { outcome })
            val model = signed(calls)
            model.submit(calls)
            assertNull(model.stored)
            assertTrue(model.result!!.isError)
        }
        assertTrue(appTransitionResult(AppTransitionOutcome.Rejected("why")).text.endsWith("why"))
    }

    @Test
    fun `should drop a review whose key no longer signs, or whose bytes were edited`() {
        val calls = Calls().apply { signError = AppTransitionException.KeyChanged(7, "changed") }
        val model = signed(calls)
        assertNull(model.review)
        assertNull(model.stored)
        assertTrue(model.error!!.contains("Key #7"))

        model.review(Calls())
        assertNotNull(model.review)
        model.editBytes("0103")
        assertNull(model.review)
    }

    @Test
    fun `should not sign with another wallet than the one that reviewed`() {
        val model = model()
        model.editBytes("0102")
        model.review(Calls(walletIdHex = "aa"))
        model.sign(Calls(walletIdHex = "bb"))
        assertNull(model.stored)
        assertTrue(model.error!!.contains("Another wallet"))
    }

    @Test
    fun `should refresh the wallet's identity after a confirmed identity update only`() {
        val update = Calls(reviewed = review(ParsedStateTransitionKind.IdentityUpdate(owner, emptyList(), listOf(2))))
        signed(update).submit(update)
        assertArrayEquals(owner, update.refreshed)

        val other = Calls()
        signed(other).submit(other)
        assertNull(other.refreshed)
    }

    @Test
    fun `should forget a signed transition on request and refuse to start when the store cannot be read`() = runTest {
        val model = signed(Calls())
        model.forget()
        assertNull(model.stored)
        assertNull(store.load(NETWORK))

        preferences.readError = IllegalStateException("disk")
        val unread = model()
        assertFalse(unread.acceptsNew)
        assertNotNull(unread.error)
    }

    @Test
    fun `should show the amount and recipient of a transfer, and every detail the fields do not cover`() {
        val transfer = appTransitionSummaryRows(
            review(ParsedStateTransitionKind.CreditTransfer(owner, ByteArray(32) { 8 }, 500uL)),
        ).toMap()
        assertEquals("500 credits", transfer["Amount"])
        assertTrue(transfer.containsKey("Recipient"))
        assertTrue("the key id is unsigned", transfer["Signing key"]!!.startsWith("#4294967295"))

        val row = ParsedBatchedTransition.Document(
            ByteArray(32), "post", ByteArray(32), "Create", null, null, complete = false, details = "title \u202E x",
        )
        val batch = summary(ParsedStateTransitionKind.Batch(owner, listOf(row)))
        assertEquals(listOf("1. title \\u{202E} x"), appTransitionDetails(batch))
        assertEquals(listOf("dump"), appTransitionDetails(summary(ParsedStateTransitionKind.Other, "dump")))
    }

    private companion object {
        const val NETWORK = 1
    }
}
