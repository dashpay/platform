package org.dashfoundation.example.ui.components

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.navigation.NavGraph.Companion.findStartDestination
import androidx.navigation.NavHostController

/** The Back arrow of a screen that is always opened from another one. */
@Composable
fun BackArrow(navController: NavHostController) {
    IconButton(onClick = { navController.popBackStack() }) {
        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
    }
}

/**
 * The Back arrow of a screen that is a tab and is also opened from other
 * screens: none when it is shown as the tab. A tab always lies on the start
 * destination (`MainScreen` pops to it), which opens no screen itself, so
 * anything else below this screen is what opened it. Remembered, so the arrow
 * does not change while the screen leaves.
 */
@Composable
fun BackArrowUnlessTab(navController: NavHostController) {
    val isOpenedFromAScreen = remember(navController) {
        val below = navController.previousBackStackEntry?.destination
        below != null && below.id != navController.graph.findStartDestination().id
    }
    if (isOpenedFromAScreen) BackArrow(navController)
}
