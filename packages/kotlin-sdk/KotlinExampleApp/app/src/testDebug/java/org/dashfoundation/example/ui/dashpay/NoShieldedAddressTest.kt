package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** "Don't allow shielded payments", in Add Contact and on a Requests row. */
@RunWith(RobolectricTestRunner::class)
class NoShieldedAddressTest {

    @get:Rule
    val compose = createComposeRule()

    private val note get() = compose.onNodeWithTag("dashpay.addContact.noShieldedAddress.note")

    @Test
    fun `should say what the request gives, and where the choice cannot be kept`() {
        var isOn by mutableStateOf(false)
        var isAlwaysGiven by mutableStateOf(false)
        compose.setContent { NoShieldedAddressSection(isOn, enabled = true, isAlwaysGiven) { isOn = it } }
        val switch = compose.onNodeWithTag("dashpay.addContact.noShieldedAddress")

        switch.assertIsOff()
        note.assertTextEquals("This request gives them a shielded address of their own to pay you at privately.")
        switch.performClick().assertIsOn()
        note.assertTextContains("This request gives them no shielded address.", substring = true)

        isAlwaysGiven = true
        note.assertTextContains("Turn this off to send it.", substring = true)
        switch.assertIsOn().performClick().assertIsOff()
    }

    @Test
    fun `should offer the choice on a Requests row beside Accept`() {
        var isOn by mutableStateOf(false)
        compose.setContent {
            IncomingRequestRow(
                item = RequestRowItem(ByteArray(32), "bob", avatarUrl = null, createdAtMillis = 0),
                isFromCode = false,
                state = IncomingRequestState(
                    offersAnswer = true,
                    isBusy = false,
                    running = null,
                    message = null,
                    isError = false,
                    sync = null,
                ),
                isSyncing = false,
                noShieldedAddress = isOn,
                onNoShieldedAddressChange = { isOn = it },
                onAccept = {},
                onIgnore = {},
                onSync = {},
            )
        }
        val box = compose.onNodeWithTag("dashpay.request.noShieldedAddress")
        box.assertIsOff().performClick().assertIsOn()
    }
}
