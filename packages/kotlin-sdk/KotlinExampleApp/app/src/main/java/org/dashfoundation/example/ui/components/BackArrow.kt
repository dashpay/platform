package org.dashfoundation.example.ui.components

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.lifecycle.compose.dropUnlessResumed
import androidx.navigation.NavGraph.Companion.findStartDestination
import androidx.navigation.NavHostController

/**
 * The Back arrow of a screen that is always opened from another one. A tap
 * counts only while the screen is the one shown: it can still be tapped while
 * it fades out, and a double tap would go back two screens.
 */
@Composable
fun BackArrow(navController: NavHostController) {
    IconButton(onClick = dropUnlessResumed { navController.popBackStack() }) {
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
