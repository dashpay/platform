package org.dashfoundation.example.ui.components

import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalBottomSheetProperties
import androidx.compose.material3.SheetValue
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.window.SecureFlagPolicy
import kotlinx.coroutines.launch

/**
 * A bottom sheet nothing but its own content can close while [busy].
 *
 * Refusing only in `onDismissRequest` is not enough: the sheet has already
 * slid away by then, and its window, now empty, stays over the app and takes
 * every touch. So a swipe or a tap outside is refused before the sheet
 * moves, and Back, which Material hides the sheet for without asking, brings
 * it back.
 *
 * [secure] blocks screenshots of the sheet. It is a window of its own, which
 * takes over the app window's flag ([HoldSecureWindow]) only when the sheet
 * itself is composed again, not when its content changes to show a secret.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun GatedBottomSheet(
    busy: () -> Boolean,
    onDismiss: () -> Unit,
    secure: Boolean = false,
    content: @Composable ColumnScope.() -> Unit,
) {
    val isBusy by rememberUpdatedState(busy)
    val scope = rememberCoroutineScope()
    val sheetState = rememberModalBottomSheetState(
        confirmValueChange = remember { { target: SheetValue -> target != SheetValue.Hidden || !isBusy() } },
    )
    ModalBottomSheet(
        onDismissRequest = {
            if (isBusy()) {
                scope.launch { sheetState.show() }
            } else {
                onDismiss()
            }
        },
        sheetState = sheetState,
        properties = ModalBottomSheetProperties(
            securePolicy = if (secure) SecureFlagPolicy.SecureOn else SecureFlagPolicy.Inherit,
        ),
        content = content,
    )
}
