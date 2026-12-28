package org.dashfoundation.example.ui.components

import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import org.dashfoundation.example.util.SensitiveClipboard

/** How long a copy button says that it copied. */
internal const val COPIED_NOTE_MILLIS = 2_000L

/** Copies a secret through [SensitiveClipboard]. From [rememberSecretCopier]. */
internal class SecretCopier(private val context: Context, private val scope: CoroutineScope) {
    /** True for a moment after each copy, for the button's text. */
    var justCopied by mutableStateOf(false)
        internal set
    internal var copies by mutableIntStateOf(0)
        private set

    fun copy(secret: String) {
        SensitiveClipboard.copy(context, scope, secret)
        copies++
    }
}

/**
 * A [SecretCopier] for the copy button of a sheet or dialog. [scope] clears
 * the clipboard and must outlive it (the application scope).
 *
 * Call it inside the sheet's content: a sheet is a window of its own, so
 * coming back to the app gives the focus to the sheet and not to the
 * activity, and a clear that fell due meanwhile runs from here.
 */
@Composable
internal fun rememberSecretCopier(scope: CoroutineScope): SecretCopier {
    val context = LocalContext.current
    val copier = remember(context, scope) { SecretCopier(context, scope) }
    LaunchedEffect(copier.copies) {
        if (copier.copies == 0) return@LaunchedEffect
        copier.justCopied = true
        delay(COPIED_NOTE_MILLIS)
        copier.justCopied = false
    }
    val focused = LocalWindowInfo.current.isWindowFocused
    LaunchedEffect(focused) {
        if (focused) SensitiveClipboard.onFocusGained(context)
    }
    return copier
}
