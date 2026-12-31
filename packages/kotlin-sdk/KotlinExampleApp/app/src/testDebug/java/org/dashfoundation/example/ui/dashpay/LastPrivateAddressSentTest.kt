package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import java.util.Date
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.example.util.formatDate
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment

/**
 * When the last private address was sent to a contact (TEST_PLAN DP-63). It is
 * all that tells a user, after the app was ended twice, that a rotation went
 * through: another one is paid for.
 */
@RunWith(RobolectricTestRunner::class)
class LastPrivateAddressSentTest {

    @get:Rule
    val compose = createComposeRule()

    private val database = DashDatabase.createInMemory(RuntimeEnvironment.getApplication())
    private val dao = database.dashpayDao()
    private val alice = ByteArray(32) { 1 }
    private val bob = ByteArray(32) { 2 }
    private var throughKeyExchange by mutableStateOf(true)

    @Before
    fun storeAlice() = runBlocking { database.identityDao().upsert(IdentityEntity(alice, networkRaw = 1)) }

    @After
    fun close() = database.close()

    private fun row(isOutgoing: Boolean, sentAt: Long, contact: ByteArray = bob) = DashpayContactRequestEntity(
        networkRaw = 1,
        ownerIdentityId = alice,
        contactIdentityId = contact,
        isOutgoing = isOutgoing,
        senderKeyIndex = 0,
        recipientKeyIndex = 0,
        accountReference = 7,
        encryptedPublicKey = ByteArray(0),
        coreHeightCreatedAt = 0,
        createdAtMillis = sentAt,
    )

    private fun store(row: DashpayContactRequestEntity) = runBlocking { dao.upsertContactRequest(row) }

    /** What the contact's page does with the stored rows. */
    private fun show() = compose.setContent {
        val rows by remember { dao.observeContactRequests(alice) }.collectAsState(emptyList())
        KeyExchangeRotationContent(
            contactName = "bob",
            hasPrivateAddress = true,
            lastSentAt = lastPrivateAddressSentAt(rows, bob, throughKeyExchange),
            state = KeyExchangeRotationState(
                offersRotation = true,
                kind = KeyExchangeRotationState.Kind.MESSAGE,
                text = null,
            ),
            isSyncing = false,
            onSync = {},
            isConfirming = false,
            onAsk = {},
            onRotate = {},
        )
    }

    private val line get() = compose.onNodeWithTag("dashpay.detail.rotate.lastSent")

    private fun assertSays(sentAt: Long) {
        compose.waitUntil(5_000) {
            runCatching { line.assertTextEquals("Last private address sent to this contact: ${formatDate(Date(sentAt))}.") }.isSuccess
        }
    }

    @Test
    fun `should say when the last one was sent, and follow a newer one`() {
        val first = 1_766_700_000_000L
        val newer = first + 90 * 60_000
        store(row(isOutgoing = false, sentAt = first - 60_000))
        store(row(isOutgoing = true, sentAt = first))
        store(row(isOutgoing = true, sentAt = first + 1, contact = ByteArray(32) { 3 }))
        show()
        assertSays(first)
        line.assertIsDisplayed()
        val button = compose.onNodeWithTag("dashpay.detail.rotate")
        assertTrue("above the button", line.getUnclippedBoundsInRoot().bottom <= button.getUnclippedBoundsInRoot().top)

        store(row(isOutgoing = true, sentAt = newer))
        assertSays(newer)
    }

    @Test
    fun `should say nothing where none was sent through a key exchange`() {
        store(row(isOutgoing = false, sentAt = 1_766_700_000_000L))
        show()
        compose.waitForIdle()
        line.assertDoesNotExist()

        store(row(isOutgoing = true, sentAt = 1_766_700_000_000L))
        assertSays(1_766_700_000_000L)
        throughKeyExchange = false
        compose.waitForIdle()
        line.assertDoesNotExist()
    }

    /** Two of one day must not read alike. */
    @Test
    fun `should give the time of day`() {
        val morning = 1_766_700_000_000L
        val texts = listOf(morning, morning + 60_000).map { lastPrivateAddressSentText(it) }
        assertEquals(2, texts.toSet().size)
    }

    @Test
    fun `should not make up a time the row does not have`() {
        assertNull(lastPrivateAddressSentAt(listOf(row(isOutgoing = true, sentAt = 0)), bob, sentThroughKeyExchange = true))
    }
}
