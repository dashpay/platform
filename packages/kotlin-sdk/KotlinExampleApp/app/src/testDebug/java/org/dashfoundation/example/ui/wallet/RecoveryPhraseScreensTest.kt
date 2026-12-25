package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.runtime.saveable.SaveableStateRegistry
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.navigation.compose.rememberNavController
import org.dashfoundation.example.di.AppContainer
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.LocalSecureWindowHolds
import org.dashfoundation.example.ui.components.SecureWindowHolds
import org.dashfoundation.example.ui.diagnostics.StoredPhraseDialog
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The recovery phrase screens with 24 words on a small screen and the largest font (TEST_PLAN CORE-01). */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w320dp-h480dp-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RecoveryPhraseScreensTest {

    @get:Rule
    val compose = createComposeRule()

    /** 24 different words, eight letters (the longest BIP-39 has) among them. */
    private val words = ("abstract absolute accident zoo ability able about above absent absorb absurd abuse " +
        "access account accuse achieve acid acoustic acquire across act action actor actual").split(" ")

    /** What the app's top and tab bars leave of this screen with this font, and the step's own padding. */
    private val contentArea = Modifier.height(176.dp).padding(16.dp)

    private fun show(fontScale: Float, content: @Composable () -> Unit) = compose.setContent {
        val density = LocalDensity.current.density
        CompositionLocalProvider(
            LocalDensity provides Density(density, fontScale),
            LocalSecureWindowHolds provides SecureWindowHolds {},
        ) { content() }
    }

    private fun lines(word: String): Int {
        val layouts = mutableListOf<TextLayoutResult>()
        val node = compose.onNodeWithText(word).fetchSemanticsNode()
        node.config.getOrNull(SemanticsActions.GetTextLayoutResult)!!.action!!(layouts)
        return layouts.single().lineCount
    }

    /** Scrolls to the end and finds the last line of the phrase whole, in what scrolls and above the button. */
    private fun assertLastWordCanBeReached(
        phrase: SemanticsMatcher,
        scrolls: SemanticsMatcher,
        button: SemanticsMatcher,
    ) {
        compose.onNode(scrolls).performSemanticsAction(SemanticsActions.ScrollBy) { it(0f, 100_000f) }
        compose.waitForIdle()
        val view = compose.onNode(scrolls).fetchSemanticsNode()
        val text = compose.onNode(phrase).fetchSemanticsNode()
        val layouts = mutableListOf<TextLayoutResult>()
        text.config[SemanticsActions.GetTextLayoutResult].action!!(layouts)
        val layout = layouts.single()
        // A text that scrolls by itself keeps its place: what moved is inside it.
        val moved = text.config.getOrNull(SemanticsProperties.VerticalScrollAxisRange)?.value?.invoke() ?: 0f
        val start = text.positionInRoot.y - moved
        val lastLine = layout.lineCount - 1
        val top = start + layout.getLineTop(lastLine)
        val bottom = start + layout.getLineBottom(lastLine)
        val seen = view.boundsInRoot
        val buttonTop = compose.onNode(button).assertIsDisplayed().fetchSemanticsNode().positionInRoot.y
        assertTrue("last line $top..$bottom, seen $seen", top >= seen.top - 1 && bottom <= seen.bottom + 1)
        assertTrue("last line ends at $bottom, button at $buttonTop", bottom <= buttonTop)
    }

    private fun left(word: String) = compose.onNodeWithText(word).fetchSemanticsNode().positionInRoot.x

    @Test
    fun `should show each of 24 words on one line with a large font`() {
        show(fontScale = 2f) { PhraseStep(words, wroteItDown = true, onWroteItDownChange = {}, onContinue = {}) }
        assertEquals(words.associateWith { 1 }, words.associateWith(::lines))
        assertEquals("one column", left(words[0]), left(words[1]))
        words.forEach { compose.onNodeWithText(it).performScrollTo().assertIsDisplayed() }
        compose.onNodeWithTag("seedBackup.continueButton").performScrollTo().assertIsDisplayed().assertIsEnabled()
    }

    @Test
    fun `should keep two columns with the normal font`() {
        show(fontScale = 1f) { PhraseStep(words, wroteItDown = true, onWroteItDownChange = {}, onContinue = {}) }
        assertEquals(words.associateWith { 1 }, words.associateWith(::lines))
        assertTrue("two columns", left(words[1]) > left(words[0]))
    }

    @Test
    fun `should confirm 24 words with taps alone`() {
        var finished = false
        show(fontScale = 2f) { QuizStep(words, onDoneChange = {}, onFinish = { finished = true }, modifier = contentArea) }
        words.forEachIndexed { index, word ->
            compose.onNodeWithTag("seedBackup.quizWord.$word").performScrollTo().performClick()
            compose.onNodeWithText("${index + 1} of 24 words").assertIsDisplayed()
        }
        // Right below the words, not below all 24 written out again.
        val done = compose.onNodeWithTag("seedBackup.createWalletButton").performScrollTo()
        val written = compose.onNodeWithText(words.joinToString(" "))
        assertTrue(done.fetchSemanticsNode().positionInRoot.y < written.fetchSemanticsNode().positionInRoot.y)
        done.performClick()
        assertTrue(finished)
    }

    @Test
    fun `should not move the words while they are tapped`() {
        show(fontScale = 2f) { QuizStep(words, onDoneChange = {}, onFinish = {}, modifier = contentArea) }
        val chip = compose.onNodeWithTag("seedBackup.quizWord.${words[8]}").performScrollTo()
        val before = chip.fetchSemanticsNode().positionInRoot
        words.take(8).forEach { word ->
            compose.onNodeWithTag("seedBackup.quizWord.$word").fetchSemanticsNode()
                .config[SemanticsActions.OnClick].action!!()
            compose.waitForIdle()
        }
        compose.onNodeWithText("8 of 24 words").assertIsDisplayed()
        assertEquals(before, chip.fetchSemanticsNode().positionInRoot)
    }

    @Test
    fun `should show that a wrong word starts over, however far the words are scrolled`() {
        show(fontScale = 2f) { QuizStep(words, onDoneChange = {}, onFinish = {}, modifier = contentArea) }
        compose.onNodeWithTag("seedBackup.quizWord.${words[0]}").performScrollTo().performClick()
        compose.onNodeWithTag("seedBackup.createWalletButton").performScrollTo()
        compose.onNodeWithTag("seedBackup.quizWord.${words[5]}").performScrollTo().performClick()
        compose.onNodeWithText("Wrong word. Start over.").assertIsDisplayed()

        val again = compose.onNodeWithTag("seedBackup.quizWord.${words[0]}").performScrollTo().assertIsDisplayed()
        again.assertHeightIsAtLeast(32.dp)
        again.performClick()
        compose.onNodeWithText("1 of 24 words").assertIsDisplayed()
    }

    @Test
    fun `should let 24 words that could not be stored be scrolled, with the button in view`() {
        show(fontScale = 2f) { UnrecoverablePhraseDialog(words.joinToString(" "), onAcknowledge = {}) }
        assertLastWordCanBeReached(
            phrase = hasTestTag("createWallet.unrecoverablePhrase"),
            scrolls = hasScrollAction() and hasAnyDescendant(hasTestTag("createWallet.unrecoverablePhrase")),
            button = hasTestTag("createWallet.unrecoverablePhrase.ack"),
        )
    }

    @Test
    fun `should let 24 stored words be scrolled in the keystore explorer`() {
        show(fontScale = 2f) { StoredPhraseDialog("ab".repeat(32), words.joinToString(" "), onDismiss = {}) }
        val phrase = hasTestTag("keystoreExplorer.revealedPhrase")
        assertLastWordCanBeReached(phrase, scrolls = phrase, button = hasText("Done"))
    }

    @Test
    fun `should offer the lengths SwiftExampleApp offers`() {
        var picked by mutableStateOf(12)
        show(fontScale = 1f) { PhraseLengthSection(picked, enabled = true, onChange = { picked = it }) }
        assertEquals(listOf(12, 15, 18, 21, 24), PHRASE_WORD_COUNTS)
        compose.onNodeWithTag("createWallet.wordCount").performClick()
        compose.onNodeWithTag("createWallet.wordCount.24").performClick()
        compose.onNode(hasText("24 words")).assertIsDisplayed()
        assertEquals(24, picked)
    }

    @Test
    fun `should start with 12 words and keep a typed phrase out of the saved state`() {
        val container = AppContainer(RuntimeEnvironment.getApplication())
        val registry = SaveableStateRegistry(restoredValues = null, canBeSaved = { true })
        val viewModel = CreateWalletViewModel()
        show(fontScale = 1f) {
            CompositionLocalProvider(
                LocalAppContainer provides container,
                LocalAppState provides container.appState,
                LocalSaveableStateRegistry provides registry,
            ) { CreateWalletScreen(rememberNavController(), viewModel) }
        }
        compose.onNodeWithText("A new 12-word recovery phrase", substring = true).assertIsDisplayed()

        compose.onNodeWithTag("createWallet.name").performTextInput("Savings")
        compose.onNodeWithTag("createWallet.importToggle").performScrollTo().performClick()
        compose.onNodeWithTag("createWallet.importMnemonic").performScrollTo().performTextInput("abstract absolute zoo")
        compose.waitForIdle()

        val saved = compose.runOnIdle { registry.performSave() }.values.flatten().map { (it as? androidx.compose.runtime.State<*>)?.value ?: it }
        assertTrue("the name is saved: $saved", saved.any { it.toString().contains("Savings") })
        assertFalse("the phrase is not", saved.any { it.toString().contains("absolute") })
        assertEquals("abstract absolute zoo", viewModel.importMnemonic)
    }
}
