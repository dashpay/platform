package org.dashfoundation.example.ui.components

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextReplacement
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.toHex
import org.dashfoundation.example.util.truncateMiddle
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The recipient a form pays is the one [RecipientPicker] shows, never an earlier one
 * (TEST_PLAN ID-04). The form here is on while there is a selection, as the transfer forms are.
 */
@RunWith(RobolectricTestRunner::class)
class RecipientPickerTest {

    @get:Rule
    val compose = createComposeRule()

    private val sender = ByteArray(32) { 1 }
    private val alice = ByteArray(32) { 2 }
    private val bob = ByteArray(32) { 3 }
    private val paid = mutableListOf<String>()
    private val recipient = mutableStateOf<RecipientSelection?>(null)
    private val answers = mutableMapOf<String, CompletableDeferred<String?>>()

    /** Answers when the test says so, also after the picker has given up on it. */
    private val scripted = RecipientNameLookup { name ->
        withContext(NonCancellable) { answers.getOrPut(name) { CompletableDeferred() }.await() }
    }
    private var lookup by mutableStateOf<RecipientNameLookup?>(scripted)

    private var network by mutableStateOf(1)

    private fun show() = compose.setContent { Form() }

    @Composable
    private fun Form() {
        var selection by recipient
        Column {
            RecipientPickerContent(
                selection = selection,
                onSelectionChange = { selection = it },
                networkRaw = network,
                identities = listOf(sender, alice).map {
                    IdentityEntity(identityId = it, identityType = "User", networkRaw = 1)
                },
                resolveName = lookup,
                excludeIdentityIdHex = sender.toHex(),
            )
            Button(
                onClick = { selection?.let { paid += it.identityIdHex } },
                enabled = selection != null,
                modifier = Modifier.testTag("pay"),
            ) { Text("Pay") }
        }
    }

    private fun type(field: String, text: String) {
        compose.onNodeWithTag("recipient.$field").performTextReplacement(text)
    }

    /** By its click action: a touch does not reach the last button in Robolectric's narrow window. */
    private fun mode(name: String) {
        compose.onNodeWithTag("recipient.mode.$name").performSemanticsAction(SemanticsActions.OnClick)
    }

    /** Let the picker ask for [name], then answer with [id]. */
    private fun answer(name: String, id: ByteArray?) {
        compose.waitUntil { name in answers }
        answers.getValue(name).complete(id?.let { """{"identityId":"${Base58.encode(it)}"}""" })
        compose.waitForIdle()
    }

    private fun assertPays(recipient: ByteArray) {
        compose.onNodeWithTag("pay").assertIsEnabled().performClick()
        compose.runOnIdle { assertEquals(recipient.toHex(), paid.last()) }
    }

    private fun assertPaysNobody() {
        compose.onNodeWithTag("pay").assertIsNotEnabled()
    }

    @Test
    fun `should pay nobody while a changed name is looked up`() {
        show()
        mode("DPNS")
        type("dpnsField", "alice.dash")
        assertPaysNobody()
        answer("alice.dash", alice)
        assertPays(alice)

        type("dpnsField", "bob.dash")
        assertPaysNobody()
        compose.waitUntil { "bob.dash" in answers }
        assertPaysNobody()
        answer("bob.dash", bob)
        assertPays(bob)

        type("dpnsField", "nobody.dash")
        answer("nobody.dash", null)
        assertPaysNobody()
        compose.onNodeWithText("Name not registered").assertExists()
    }

    @Test
    fun `should not select the answer to a name that was changed meanwhile`() {
        show()
        mode("DPNS")
        type("dpnsField", "alice.dash")
        compose.waitUntil { "alice.dash" in answers }
        type("dpnsField", "bob.dash")
        answer("alice.dash", alice)
        assertPaysNobody()
        answer("bob.dash", bob)
        assertPays(bob)
    }

    @Test
    fun `should not let a late answer replace the id entered meanwhile`() {
        show()
        mode("DPNS")
        type("dpnsField", "alice.dash")
        compose.waitUntil { "alice.dash" in answers }
        mode("Manual")
        type("manualField", Base58.encode(bob))
        answer("alice.dash", alice)
        assertPays(bob)
    }

    @Test
    fun `should look the name up again when the SDK changes`() {
        show()
        mode("DPNS")
        type("dpnsField", "alice.dash")
        answer("alice.dash", alice)
        assertPays(alice)
        answers.clear()
        compose.runOnIdle { lookup = RecipientNameLookup(scripted::resolve) }
        compose.waitForIdle()
        assertPaysNobody()
        answer("alice.dash", bob)
        assertPays(bob)
        compose.runOnIdle { lookup = null }
        compose.waitForIdle()
        assertPaysNobody()
    }

    @Test
    fun `should drop the recipient when the network changes`() {
        show()
        compose.onNodeWithTag("recipient.identityPicker").performClick()
        compose.onNodeWithText(short(alice)).performClick()
        assertPays(alice)
        compose.runOnIdle { network = 2 }
        compose.waitForIdle()
        assertPaysNobody()

        mode("Manual")
        type("manualField", Base58.encode(alice))
        assertPays(alice)
        compose.runOnIdle { network = 1 }
        compose.waitForIdle()
        assertPaysNobody()
        mode("Identities")
        mode("Manual")
        assertPaysNobody()
    }

    @Test
    fun `should not select the answer to a lookup begun on another network`() {
        show()
        mode("DPNS")
        type("dpnsField", "alice.dash")
        compose.waitUntil { "alice.dash" in answers }
        val begunBefore = answers.remove("alice.dash")!!
        compose.runOnIdle { network = 2 }
        compose.waitUntil { "alice.dash" in answers }
        begunBefore.complete("""{"identityId":"${Base58.encode(alice)}"}""")
        compose.waitForIdle()
        assertPaysNobody()
        answer("alice.dash", bob)
        assertPays(bob)
    }

    @Test
    fun `should keep the recipient of a restored form unless the network changed`() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent { Form() }
        mode("Manual")
        type("manualField", Base58.encode(alice))
        restoration.emulateSavedInstanceStateRestore()
        assertPays(alice)
        network = 2
        restoration.emulateSavedInstanceStateRestore()
        assertPaysNobody()
    }

    @Test
    fun `should take an id as base58 or hex and drop it when it is changed`() {
        show()
        mode("Manual")
        type("manualField", Base58.encode(alice))
        assertPays(alice)
        type("manualField", bob.toHex())
        assertPays(bob)
        type("manualField", bob.toHex().dropLast(1))
        assertPaysNobody()
        type("manualField", Base58.encode(alice))
        mode("Identities")
        assertPaysNobody()
        mode("Manual")
        assertPays(alice)
    }

    @Test
    fun `should not offer or take the sender`() {
        show()
        compose.onNodeWithTag("recipient.identityPicker").performClick()
        compose.onNodeWithText(short(sender)).assertDoesNotExist()
        compose.onNodeWithText(short(alice)).performClick()
        assertPays(alice)
        mode("Manual")
        for (own in listOf(Base58.encode(sender), sender.toHex())) {
            type("manualField", own)
            assertPaysNobody()
            compose.onNodeWithText("That's the sender — pick a different recipient.").assertExists()
        }
        mode("DPNS")
        type("dpnsField", "me.dash")
        answer("me.dash", sender)
        assertPaysNobody()
        compose.onNodeWithText("Lookup failed: That's the sender").assertExists()
    }

    private fun short(id: ByteArray) = truncateMiddle(Base58.encode(id), 6, 4)
}
