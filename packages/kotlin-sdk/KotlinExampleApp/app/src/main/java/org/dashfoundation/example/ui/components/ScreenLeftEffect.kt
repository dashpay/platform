package org.dashfoundation.example.ui.components

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController

/**
 * Runs [onLeft] as soon as the screen this is part of is left for another one,
 * another tab included, before that one is drawn. Unlike an effect that is
 * disposed, it does not run when the device turns and the screen is made anew.
 */
@Composable
internal fun ScreenLeftEffect(navController: NavController, onLeft: () -> Unit) {
    val ownEntryId = (LocalLifecycleOwner.current as? NavBackStackEntry)?.id
    val currentOnLeft by rememberUpdatedState(onLeft)
    DisposableEffect(navController, ownEntryId) {
        val listener = NavController.OnDestinationChangedListener { controller, _, _ ->
            if (ownEntryId != null && controller.currentBackStackEntry?.id != ownEntryId) currentOnLeft()
        }
        navController.addOnDestinationChangedListener(listener)
        onDispose { navController.removeOnDestinationChangedListener(listener) }
    }
}
