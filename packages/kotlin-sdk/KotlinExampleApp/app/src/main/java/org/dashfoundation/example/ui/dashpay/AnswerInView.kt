package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier

/**
 * For a text that answers a tap: the page scrolls to it whenever [answer]
 * becomes another one that is not null, as far as it takes to show all of it,
 * and not at all where it is in view.
 */
@Composable
internal fun rememberAnswerInView(answer: String?): Modifier {
    val requester = remember { BringIntoViewRequester() }
    LaunchedEffect(answer) { if (answer != null) requester.bringIntoViewOnceLaidOut() }
    return Modifier.bringIntoViewRequester(requester)
}

/**
 * For an effect of the composition that changed the page: a frame later it is
 * laid out, and what the change pushed out of view is known to be so.
 */
internal suspend fun BringIntoViewRequester.bringIntoViewOnceLaidOut() {
    withFrameNanos { }
    bringIntoView()
}
