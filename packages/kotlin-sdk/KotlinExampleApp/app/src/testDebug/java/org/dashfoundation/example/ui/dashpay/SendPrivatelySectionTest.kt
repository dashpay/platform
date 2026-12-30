package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The choice between the two older kinds of contact request in Add Contact. */
@RunWith(RobolectricTestRunner::class)
class SendPrivatelySectionTest {

    @get:Rule
    val compose = createComposeRule()

    private val switch get() = compose.onNodeWithTag("dashpay.addContact.sendPrivately")
    private val note get() = compose.onNodeWithTag("dashpay.addContact.sendPrivately.note")

    /** Off is where it starts, and what goes out then names both identities on chain. */
    @Test
    fun `should say what the request does that the switch stands for, before the tap that sends it`() {
        var sendPrivately by mutableStateOf(false)
        compose.setContent { SendPrivatelySection(sendPrivately, enabled = true) { sendPrivately = it } }
        val public = "This request is public: anybody can see on chain which two identities it connects."

        switch.assertIsOff()
        note.assertTextEquals(public)
        switch.performClick().assertIsOn()
        note.assertTextEquals("Paid from this wallet's shielded balance, so nothing on chain names either of you.")
        switch.performClick().assertIsOff()
        note.assertTextEquals(public)
    }
}
