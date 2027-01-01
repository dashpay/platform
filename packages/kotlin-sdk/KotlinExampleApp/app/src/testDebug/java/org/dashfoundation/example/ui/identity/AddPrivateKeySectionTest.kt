package org.dashfoundation.example.ui.identity

import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Typing the private key of an identity key this device does not hold. */
@RunWith(RobolectricTestRunner::class)
class AddPrivateKeySectionTest {

    @get:Rule
    val compose = createComposeRule()

    private var stored = 0
    private val typed = mutableListOf<String>()

    private fun show(import: suspend (String) -> Int?) = compose.setContent {
        AddPrivateKeySection(shownKeyId = 3, enabled = true, import = { typed += it; import(it) }, onStored = { stored++ })
    }

    private fun submit() {
        compose.onNodeWithTag("keyDetail.addPrivateKey.input").performTextInput("ab")
        compose.onNodeWithTag("keyDetail.addPrivateKey.submit").assertIsEnabled().performClick()
        compose.waitForIdle()
    }

    @Test
    fun `should hand the typed text over, clear it once stored and say so`() {
        show { 3 }
        compose.onNodeWithTag("keyDetail.addPrivateKey.submit").assertIsNotEnabled()
        submit()
        assertEquals(listOf("ab"), typed)
        assertEquals(1, stored)
        compose.onNodeWithTag("keyDetail.addPrivateKey.result").assertTextContains("validated and stored", substring = true)
        // Cleared: nothing is left to submit.
        compose.onNodeWithTag("keyDetail.addPrivateKey.submit").assertIsNotEnabled()
    }

    @Test
    fun `should store nothing and show the reason for a key of another identity or text that is no key`() {
        show { if (typed.size == 1) null else throw IllegalArgumentException("not a private key") }
        submit()
        compose.onNodeWithTag("keyDetail.addPrivateKey.result").assertTextContains("Nothing was stored", substring = true)
        submit()
        compose.onNodeWithTag("keyDetail.addPrivateKey.result").assertTextContains("not a private key")
        assertEquals(0, stored)
    }
}
